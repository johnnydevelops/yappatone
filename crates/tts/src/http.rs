//! A shared HTTP client setup (rustls with the pure-Rust `ring` provider, so builds need no
//! C toolchain or system OpenSSL on any platform).

use std::sync::Arc;
use std::time::Duration;

/// Generic user agent: never identifies the user or their machine.
pub const DEFAULT_USER_AGENT: &str = concat!("Yappatone/", env!("CARGO_PKG_VERSION"));

/// An agent with Yappatone's TLS setup and the given user agent / overall timeout.
// `ring` is deprecated in rustls only because it lacks post-quantum key exchange; that's an
// acceptable trade for fetching TTS audio and sound effects without a C toolchain.
#[allow(deprecated)]
pub fn agent_with(user_agent: &str, timeout: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent(user_agent)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

/// An agent with the default user agent and a 30 s timeout.
pub fn agent() -> ureq::Agent {
    agent_with(DEFAULT_USER_AGENT, Duration::from_secs(30))
}
