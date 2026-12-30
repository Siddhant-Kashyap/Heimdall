# Homebrew tap

`brew install siddhant-kashyap/glide/glide` reads the formula from the GitHub repository
`Siddhant-Kashyap/homebrew-glide` (file `Formula/glide.rb`).

Each release (`git tag v0.1.0 && git push origin v0.1.0`) builds the macOS binaries and
attaches `glide.rb`, already filled in with the version and the SHA-256 sums. Copy that file to
`Formula/glide.rb` in the tap repository and push it.

The formula installs a prebuilt binary rather than building from source, because building the
speech engine downloads its libraries, which Homebrew's build sandbox doesn't allow.
