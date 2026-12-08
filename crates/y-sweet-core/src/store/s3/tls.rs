use reqwest::{Client, ClientBuilder};
use rustls::{crypto::aws_lc_rs, ClientConfig, RootCertStore};
use std::sync::Arc;

fn config(roots: RootCertStore) -> ClientConfig {
    // Select AWS-LC per client, independent of any process-wide provider installed
    // by an embedding application. prefer-post-quantum puts X25519MLKEM768 first
    // while retaining X25519/P-256/P-384 and TLS 1.2 interoperability.
    ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("AWS-LC supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn builder(roots: RootCertStore) -> ClientBuilder {
    // A preconfigured rustls client retains normal certificate/hostname checks.
    // reqwest's no-provider feature otherwise requires a process-wide provider,
    // and would verify against the platform's roots instead of the WebPKI ones.
    Client::builder().tls_backend_preconfigured(config(roots))
}

pub(super) fn client() -> Client {
    builder(RootCertStore::from_iter(
        webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
    ))
    .build()
    .expect("S3 HTTP client can be initialized")
}

#[cfg(test)]
mod tests;
