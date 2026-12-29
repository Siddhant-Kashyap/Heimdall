fn main() {
    cfg_aliases::cfg_aliases! {
        // The browser build of the remote.
        wasm_browser: { all(target_family = "wasm", target_os = "unknown") },
    }
}
