//! Microsoft Edge's online "Read aloud" voices, spoken to directly over a WebSocket.
//!
//! One connection per sentence: send the audio format, send the SSML, collect the MP3
//! chunks until `turn.end`. The service wants the same headers and `Sec-MS-GEC` token the
//! browser sends; [`gec`] computes the token (current format, v2).

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

const HOST: &str = "speech.platform.bing.com";
const PATH: &str = "/consumer/speech/synthesize/readaloud/edge/v1";
const TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
const CHROMIUM_FULL_VERSION: &str = "143.0.3650.75";
const CHROMIUM_MAJOR: &str = "143";
const FORMAT: &str = "audio-24khz-48kbitrate-mono-mp3";

/// Seconds to add to this computer's clock, learned from the service when it rejects a token.
static SKEW: AtomicI64 = AtomicI64::new(0);

/// Synthesizes one sentence. Returns MP3 bytes (empty if there was nothing to say).
pub async fn synth(text: &str, voice: &str, rate: &str) -> Result<Vec<u8>> {
    let text = clean(text);
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match synth_once(&text, voice, rate).await {
        Err(e) if matches!(e.downcast_ref::<Rejected>(), Some(Rejected(Some(_)))) => {
            // Our clock is off: the token is time-based. Correct it and try once more.
            let Some(Rejected(Some(server))) = e.downcast_ref::<Rejected>() else { unreachable!() };
            SKEW.store(server - unix_now_raw(), Ordering::Relaxed);
            synth_once(&text, voice, rate).await
        }
        r => r,
    }
}

#[derive(Debug)]
struct Rejected(Option<i64>);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the voice service refused the connection")
    }
}

impl std::error::Error for Rejected {}

async fn synth_once(text: &str, voice: &str, rate: &str) -> Result<Vec<u8>> {
    let url = format!(
        "wss://{HOST}{PATH}?TrustedClientToken={TRUSTED_CLIENT_TOKEN}&ConnectionId={}&Sec-MS-GEC={}&Sec-MS-GEC-Version=2-{CHROMIUM_FULL_VERSION}",
        hex_id(),
        gec(unix_now()),
    );
    let mut req = url.into_client_request()?;
    let h = req.headers_mut();
    let ua = format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROMIUM_MAJOR}.0.0.0 Safari/537.36 Edg/{CHROMIUM_MAJOR}.0.0.0"
    );
    for (k, v) in [
        ("Pragma", "no-cache".to_string()),
        ("Cache-Control", "no-cache".to_string()),
        ("Origin", "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold".to_string()),
        ("User-Agent", ua),
        ("Accept-Encoding", "gzip, deflate, br, zstd".to_string()),
        ("Accept-Language", "en-US,en;q=0.9".to_string()),
        ("Cookie", format!("muid={};", hex_id().to_uppercase())),
    ] {
        h.insert(k, HeaderValue::from_str(&v)?);
    }

    let tcp = tokio::net::TcpStream::connect((HOST, 443)).await.context("reaching the voice service")?;
    let tls = tls()
        .connect(rustls_pki_types::ServerName::try_from(HOST)?, tcp)
        .await
        .context("securing the connection to the voice service")?;
    let (mut ws, _) = match tokio_tungstenite::client_async(req, tls).await {
        Ok(ok) => ok,
        Err(WsError::Http(resp)) => {
            let server = resp
                .headers()
                .get("date")
                .and_then(|d| d.to_str().ok())
                .and_then(|d| httpdate::parse_http_date(d).ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            return Err(Rejected(if resp.status() == 403 { server } else { None }).into());
        }
        Err(e) => return Err(e).context("opening the voice service"),
    };

    let now = js_date(unix_now());
    ws.send(Message::text(format!(
        "X-Timestamp:{now}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n\
{{\"context\":{{\"synthesis\":{{\"audio\":{{\"metadataoptions\":{{\"sentenceBoundaryEnabled\":\"true\",\"wordBoundaryEnabled\":\"false\"}},\"outputFormat\":\"{FORMAT}\"}}}}}}}}\r\n"
    )))
    .await?;
    ws.send(Message::text(format!(
        "X-RequestId:{}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{now}Z\r\nPath:ssml\r\n\r\n{}",
        hex_id(),
        ssml(text, voice, rate)
    )))
    .await?;

    let mut audio = Vec::new();
    while let Some(msg) = ws.next().await {
        match msg? {
            Message::Text(t) => {
                if header(t.as_bytes(), "Path") == Some("turn.end") {
                    let _ = ws.close(None).await;
                    if audio.is_empty() {
                        bail!("the voice service sent no audio");
                    }
                    return Ok(audio);
                }
            }
            Message::Binary(b) => {
                if b.len() < 2 {
                    bail!("the voice service sent a broken message");
                }
                let n = u16::from_be_bytes([b[0], b[1]]) as usize;
                let Some(head) = b.get(2..2 + n) else { bail!("the voice service sent a broken message") };
                if header(head, "Path") == Some("audio") {
                    audio.extend_from_slice(&b[2 + n..]);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    bail!("the voice service hung up before finishing")
}

fn tls() -> tokio_rustls::TlsConnector {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let cfg = CONFIG.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        // ring, like the rest of Glide: aws-lc-rs would need cmake and NASM to build on Windows.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    });
    tokio_rustls::TlsConnector::from(cfg.clone())
}

/// One header's value from a message's header block ("Key:value\r\n…").
fn header<'a>(block: &'a [u8], key: &str) -> Option<&'a str> {
    let end = block.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(block.len());
    std::str::from_utf8(&block[..end]).ok()?.split("\r\n").find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k == key).then_some(v)
    })
}

fn ssml(text: &str, voice: &str, rate: &str) -> String {
    format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'><voice name='{}'><prosody pitch='+0Hz' rate='{}' volume='+0%'>{}</prosody></voice></speak>",
        escape(voice),
        escape(rate),
        escape(text)
    )
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The service rejects some control characters.
fn clean(s: &str) -> String {
    s.chars().map(|c| if matches!(c as u32, 0..=8 | 11..=12 | 14..=31) { ' ' } else { c }).collect()
}

fn hex_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("random bytes");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unix_now_raw() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs() as i64
}

fn unix_now() -> i64 {
    unix_now_raw() + SKEW.load(Ordering::Relaxed)
}

/// "Tue Dec 29 2026 20:35:18 GMT+0000 (Coordinated Universal Time)"
fn js_date(unix: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{} {} {:02} {} {:02}:{:02}:{:02} GMT+0000 (Coordinated Universal Time)",
        DAYS[days.rem_euclid(7) as usize],
        MONTHS[(m - 1) as usize],
        d,
        y,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

// ---------- Sec-MS-GEC, v2 ----------

const M: u64 = 0xFFFF_FFFF;
const WIN_EPOCH: i64 = 11_644_473_600;

const SHA_INITIAL: [u64; 8] = [0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19];
const SHA_STATE: [u64; 8] = [0xFD9FBEA2, 0x91243CE7, 0xBE499094, 0xCD2E1E0A, 0x6C006F49, 0x04BD35AB, 0xFEB0A7E4, 0x03EFFBD2];
const SHA_SCHEDULE: [u64; 14] = [
    0xEB24BF9E, 0x1558691F, 0xA0C09EE2, 0x0CFA32BA, 0xA622EE8C, 0xD1DD9491, 0xC0DD25A0, 0xF9E70AB6, 0xF0C31573, 0x7058CE4E,
    0x7188E606, 0x00E5AB33, 0xD258B060, 0x72766564,
];
const K: [u64; 64] = [
    0x428A2F98, 0x71374491, 0xB5C0FBCF, 0xE9B5DBA5, 0x3956C25B, 0x59F111F1, 0x923F82A4, 0xAB1C5ED5, 0xD807AA98, 0x12835B01,
    0x243185BE, 0x550C7DC3, 0x72BE5D74, 0x80DEB1FE, 0x9BDC06A7, 0xC19BF174, 0xE49B69C1, 0xEFBE4786, 0x0FC19DC6, 0x240CA1CC,
    0x2DE92C6F, 0x4A7484AA, 0x5CB0A9DC, 0x76F988DA, 0x983E5152, 0xA831C66D, 0xB00327C8, 0xBF597FC7, 0xC6E00BF3, 0xD5A79147,
    0x06CA6351, 0x14292967, 0x27B70A85, 0x2E1B2138, 0x4D2C6DFC, 0x53380D13, 0x650A7354, 0x766A0ABB, 0x81C2C92E, 0x92722C85,
    0xA2BFE8A1, 0xA81A664B, 0xC24B8B70, 0xC76C51A3, 0xD192E819, 0xD6990624, 0xF40E3585, 0x106AA070, 0x19A4C116, 0x1E376C08,
    0x2748774C, 0x34B0BCB5, 0x391C0CB3, 0x4ED8AA4A, 0x5B9CCA4F, 0x682E6FF3, 0x748F82EE, 0x78A5636F, 0x84C87814, 0x8CC70208,
    0x90BEFFFA, 0xA4506CEB, 0xBEF9A3F7, 0xC67178F2,
];
const SHA_ADJUSTMENT: u64 = 0xC9DC06A7;
const SIGMA0_ADJUSTMENT: u64 = 0x059C0B80;
const SIGMA1_ADJUSTMENT: u64 = 0x000B92C0;
const CS64_COEFFICIENTS: [(u64, u64); 14] = [
    (0xE82E91B1, 0xB32700D0),
    (0x44DE24C6, 0x88DFF51D),
    (0x3BEB65BC, 0x29514038),
    (0xC89C5933, 0xB328CBDF),
    (0x8D1EC211, 0xD405B4D5),
    (0x314EF5D5, 0x26E55F3C),
    (0xE92491B1, 0x607801C6),
    (0xF0A5B9D5, 0x82B2C1FB),
    (0x06064CF3, 0xFA51A3DA),
    (0xDA79FA60, 0x207CC464),
    (0xBED20560, 0x3C3C74F3),
    (0x89F9C9F8, 0xD2D14B61),
    (0x35FA38C6, 0xBB04A2C1),
    (0xCB49E3C6, 0xC5626167),
];
const CS64_FACTOR: u64 = 0x82893933;
const CS64_ADJUSTMENT0: u64 = 0xF2F90B1A;
const CS64_ADJUSTMENT1: u64 = 0x0B1A0000;

/// The `Sec-MS-GEC` token for a Unix time: "<cs64 hex>-<digest hex>", both upper case.
pub(crate) fn gec(unix: i64) -> String {
    let mut t = unix + WIN_EPOCH;
    t -= t.rem_euclid(300);
    // Computed in floating point by the reference implementation: keep its rounding.
    let ticks = format!("{:.0}", t as f64 * 1e7);
    let data = format!("{ticks}{TRUSTED_CLIENT_TOKEN}").into_bytes();
    let digest = sha_digest(&data);
    let (a, b) = cs64(&data, &digest);
    let mut cs = [0u8; 8];
    cs[..4].copy_from_slice(&(a as u32).to_le_bytes());
    cs[4..].copy_from_slice(&(b as u32).to_le_bytes());
    format!("{}-{}", upper_hex(&cs), upper_hex(&digest))
}

fn upper_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn rol16(v: u64) -> u64 {
    let v = v & M;
    ((v << 16) | (v >> 16)) & M
}

fn sigma0(v: u64) -> u64 {
    ((v >> 7) ^ (v << 25) ^ (v >> 18) ^ (v << 14) ^ (v >> 3)) & M
}

fn sigma1(v: u64) -> u64 {
    ((v >> 17) ^ (v << 15) ^ (v >> 19) ^ (v << 13) ^ (v >> 10)) & M
}

fn big_sigma(x: u64, a: u32, b: u32, c: u32) -> u64 {
    let r = x.wrapping_mul(0x1_0000_0001);
    (r >> a) ^ (r >> b) ^ (r >> c)
}

/// SHA-256 rounds from `first` to 63 over `state` (the reference resumes at round 14 in the
/// first block, with one round constant changed).
fn rounds(state: [u64; 8], w: &[u64], first: usize) -> [u64; 8] {
    let mut k = K;
    if first == 14 {
        k[14] = SHA_ADJUSTMENT;
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
    for i in first..64 {
        let t1 = h
            .wrapping_add(big_sigma(e, 6, 11, 25))
            .wrapping_add(g ^ (e & (f ^ g)))
            .wrapping_add(k[i])
            .wrapping_add(w[i]);
        let t2 = big_sigma(a, 2, 13, 22).wrapping_add((a & b) | (c & (a | b)));
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1) & M;
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2) & M;
    }
    [a, b, c, d, e, f, g, h]
}

fn expand(w: &mut Vec<u64>, first: usize) {
    for i in first..64 {
        let (x, y) = (w[i - 2], w[i - 15]);
        let s1 = (x >> 17) ^ (x << 15) ^ (x >> 19) ^ (x << 13) ^ (x >> 10);
        let s0 = (y >> 7) ^ (y << 25) ^ (y >> 18) ^ (y << 14) ^ (y >> 3);
        w.push(s1.wrapping_add(w[i - 7]).wrapping_add(s0).wrapping_add(w[i - 16]) & M);
    }
}

fn sha_init(data: &[u8]) -> [u64; 8] {
    let be = |b: &[u8]| b.iter().fold(0u64, |acc, x| (acc << 8) | u64::from(*x));
    let mut w = vec![0u64; 14];
    w.push(be(&data[..3]));
    w.push(be(&data[3..7]));
    for i in 16..30 {
        let mut v = SHA_SCHEDULE[i - 16];
        if i - 2 >= 14 {
            let s = sigma1(w[i - 2]);
            v = v.wrapping_add(if i == 16 { s ^ SIGMA1_ADJUSTMENT } else { s });
        }
        if i - 7 >= 14 {
            v = v.wrapping_add(w[i - 7]);
        }
        if i - 15 >= 14 {
            let s = sigma0(w[i - 15]);
            v = v.wrapping_add(if i == 29 { s ^ SIGMA0_ADJUSTMENT } else { s });
        }
        w.push(v & M);
    }
    w.push(
        sigma1(w[28])
            .wrapping_add(w[23])
            .wrapping_add(sigma0(w[15]))
            .wrapping_add(w[14])
            .wrapping_add(SHA_ADJUSTMENT)
            .wrapping_sub(K[14])
            & M,
    );
    expand(&mut w, 31);
    let working = rounds(SHA_STATE, &w, 14);
    std::array::from_fn(|i| SHA_INITIAL[i].wrapping_add(working[i]) & M)
}

fn sha_digest(data: &[u8]) -> [u8; 32] {
    let length = 57 + data.len();
    let mut padded = data[7..].to_vec();
    padded.push(0x80);
    padded.resize(padded.len() + (55i64 - length as i64).rem_euclid(64) as usize, 0);
    padded.extend_from_slice(&((length * 8) as u64).to_be_bytes());
    let mut state = sha_init(&data[..7]);
    for block in padded.chunks(64) {
        let mut w: Vec<u64> = block.chunks(4).map(|c| u64::from(u32::from_be_bytes([c[0], c[1], c[2], c[3]]))).collect();
        expand(&mut w, 16);
        let working = rounds(state, &w, 0);
        state = std::array::from_fn(|i| state[i].wrapping_add(working[i]) & M);
    }
    let mut out = [0u8; 32];
    for (i, s) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&(*s as u32).to_be_bytes());
    }
    out
}

fn cs64(data: &[u8], digest: &[u8; 32]) -> (u64, u64) {
    let le = |b: &[u8]| u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let key_a = le(&digest[0..4]) | 1;
    let key_b = le(&digest[4..8]) | 1;
    let factors = [key_a.wrapping_mul(CS64_FACTOR) & M, key_b.wrapping_mul(CS64_FACTOR) & M];
    let mut terms: Vec<u64> =
        CS64_COEFFICIENTS.iter().enumerate().map(|(i, (c, _))| c.wrapping_mul(factors[i % 2]) & M).collect();
    let mut offsets: Vec<u64> = CS64_COEFFICIENTS.iter().map(|(_, o)| *o).collect();
    let mut bytes = vec![0u8];
    bytes.extend_from_slice(data);
    bytes.resize(bytes.len().div_ceil(4) * 4, 0);
    let mut words: Vec<u64> = bytes.chunks(4).map(le).collect();
    if words.len() % 2 == 1 {
        words.push(0);
    }
    for (i, word) in words.into_iter().enumerate() {
        let mut term = word.wrapping_mul(if i % 2 == 0 { key_a } else { key_b });
        let mut offset = rol16(word).wrapping_mul(if i % 2 == 0 { 0xEF0569FB } else { 0xC31713DB });
        if i == 0 {
            term = term.wrapping_add(CS64_ADJUSTMENT0.wrapping_mul(factors[0]));
            offset = offset.wrapping_add(CS64_ADJUSTMENT1);
        }
        terms.push(term & M);
        offsets.push(offset & M);
    }
    let (mut swap_acc, mut swap_last, mut state, mut acc) = (0u64, 0u64, 0u64, 0u64);
    for i in (0..terms.len()).step_by(2) {
        let (x, y) = (terms[i], terms[i + 1]);
        let t = rol16(offsets[i].wrapping_add(x) & M);
        let q = t.wrapping_mul(0x76F50F34) & M;
        swap_acc = swap_acc.wrapping_add(rol16(q).wrapping_mul(0xC3EFEA97).wrapping_add(q) & M);
        let t = rol16(offsets[i + 1].wrapping_add(y) & M);
        let q = t.wrapping_mul(0x1881CE3C) & M;
        swap_last = rol16(q).wrapping_mul(0x35BD1EC9).wrapping_add(q) & M;
        swap_acc = swap_acc.wrapping_add(swap_last) & M;

        state = state.wrapping_mul(key_a).wrapping_add(x) & M;
        state = rol16(state).wrapping_mul(0xCF98B111) & M;
        state = rol16(state).wrapping_mul(0x87085B9F) & M;
        state = rol16(state).wrapping_mul(0x12CEB96D) & M;
        state = rol16(state).wrapping_mul(0x257E1D83) & M;
        acc = acc.wrapping_add(state);
        let mut t = state.wrapping_mul(key_b).wrapping_add(y) & M;
        t = rol16(t).wrapping_mul(0xA27416F5) & M;
        t = rol16(t).wrapping_mul(0xD38396FF) & M;
        state = rol16(rol16(t).wrapping_mul(0x7C932B89) & M).wrapping_mul(0xBFA49F69) & M;
        acc = acc.wrapping_add(state) & M;
    }
    (swap_last ^ state, swap_acc ^ acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_matches_the_reference() {
        // From edge-tts 7.4.2: generate_sec_ms_gec_v2(unix_timestamp=…)
        for (unix, want) in include!("edge_vectors.in") {
            assert_eq!(gec(unix), want, "at {unix}");
        }
    }

    #[test]
    fn js_dates() {
        assert_eq!(js_date(0), "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)");
        assert_eq!(js_date(1_798_576_518), "Tue Dec 29 2026 20:35:18 GMT+0000 (Coordinated Universal Time)");
        assert_eq!(js_date(951_782_400), "Tue Feb 29 2000 00:00:00 GMT+0000 (Coordinated Universal Time)");
    }

    #[test]
    fn headers_and_escaping() {
        assert_eq!(header(b"X-RequestId:abc\r\nPath:turn.end\r\n\r\n{}", "Path"), Some("turn.end"));
        assert_eq!(header(b"Path:audio\r\nContent-Type:audio/mpeg", "Path"), Some("audio"));
        assert_eq!(escape("a<b & c>"), "a&lt;b &amp; c&gt;");
        assert_eq!(clean("a\u{b}b"), "a b");
    }

    /// Speaks through the real service. `cargo test -p glide-voice edge -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn edge_live() {
        let mp3 = synth("Hello from Glide.", "en-US-AvaNeural", "+10%").await.unwrap();
        assert!(mp3.len() > 2000, "{} bytes", mp3.len());
        // The player's decoder reads it: about a second of 24 kHz audio.
        let samples = rodio::Decoder::new(std::io::Cursor::new(mp3)).unwrap().count();
        assert!(samples > 12_000, "{samples} samples");
    }
}
