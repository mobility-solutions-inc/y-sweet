# Native S3 TLS

The native S3 store explicitly uses rustls's AWS-LC provider with
`prefer-post-quantum`. It offers **X25519MLKEM768 first**, followed by P-384,
X25519 and P-256. The hybrid group combines classical X25519 with ML-KEM-768.
TLS 1.2 and classical TLS 1.3 remain available for S3-compatible endpoints.
This is a preference, not a requirement that every endpoint negotiate PQ TLS.

Since rustls 0.23.49, the first connection to an endpoint sends key shares for
X25519MLKEM768 and P-384 (previously X25519). A TLS 1.3 endpoint that supports
neither, such as one limited to X25519 or P-256, needs an extra round trip
(HelloRetryRequest) on that connection.

The client keeps the same Mozilla/WebPKI trust anchors and standard certificate,
hostname and handshake signature verification. It does not install or rely on a
process-wide provider. Authentication and S3 request signing are unchanged.
WebAssembly continues using its host fetch/TLS implementation; this change does
not claim PQ TLS for workers or browsers.

## Dependency behavior checked

The locked native versions are reqwest 0.13.5, rustls 0.23.49 and aws-lc-rs
1.20.0. Reqwest's `rustls` feature enables its own AWS-LC provider and verifies
against the platform's roots through rustls-platform-verifier. Its
`rustls-no-provider` feature avoids both, but reqwest then requires a
process-wide provider. Merely adding a rustls dependency with AWS-LC features is
insufficient. The S3 client therefore passes a
`ClientConfig::builder_with_provider(aws_lc_rs::default_provider())` configuration
with the WebPKI roots to reqwest's `tls_backend_preconfigured`. Reqwest 0.13
still links rustls-platform-verifier with `rustls-no-provider`, but a
preconfigured client never uses it.

Primary references checked for this implementation:

- [Reqwest 0.13.5 feature definitions](https://docs.rs/crate/reqwest/0.13.5/source/Cargo.toml.orig)
- [Reqwest 0.13.5 provider selection and preconfigured TLS](https://github.com/seanmonstar/reqwest/blob/v0.13.5/src/async_impl/client.rs)
- [Rustls 0.23.49 features](https://docs.rs/rustls/0.23.49/rustls/#crate-features)
- [Rustls 0.23.49 AWS-LC group ordering](https://github.com/rustls/rustls/blob/v/0.23.49/rustls/src/crypto/aws_lc_rs/mod.rs)
- [Rustls 0.23.49 key share change](https://github.com/rustls/rustls/releases/tag/v%2F0.23.49)
- [AWS S3 hybrid PQ TLS guidance](https://docs.aws.amazon.com/AmazonS3/latest/userguide/pqtls-how-to.html)

Lockfiles can retain optional or other-target packages such as ring; the
**resolved native binary graph** determines whether they are enabled.
Native-only dependencies keep AWS-LC out of the wasm target's active graph.

## Reproduce validation

From the repository root:

```sh
python3 tests/check-tls-features.py
cargo test --locked --workspace --manifest-path crates/Cargo.toml
cargo clippy --locked --all-features --manifest-path crates/Cargo.toml
cargo clippy --locked --all-targets --manifest-path crates/Cargo.toml
cargo build --locked --release --bin y-sweet --manifest-path crates/Cargo.toml
cargo check --locked --target wasm32-unknown-unknown --manifest-path crates/y-sweet-worker/Cargo.toml
python3 tests/probe-s3-tls.py crates/target/release/y-sweet
```

The feature check fails if the native binary loses the PQ preference, enables
ring/native TLS, or resolves multiple rustls versions. It runs in unit-test CI.
The local protocol tests complete HTTPS HEAD requests and check negotiated key
exchange: hybrid TLS 1.3, classical TLS 1.3, and TLS 1.2. They also reject an
untrusted certificate and a trusted certificate with the wrong hostname. The
hybrid test installs a classical-only process default to ensure it cannot
override the S3 configuration. Test certificates and keys are generated in memory.
Docker PR CI builds both amd64 and arm64 without publishing an image.

The optional live probe runs the **real release binary** with a fresh environment
and dummy credentials. Its only S3 operation is startup's HEAD of a random bucket
name at the public us-east-2 dualstack endpoint. It does not load real credentials,
address a production bucket, create objects, or accept document connections.
Expected HTTP 403/404 is evidence of completed HTTP over certificate-verified TLS,
not an authentication success.

A loopback CONNECT relay forwards TLS bytes unchanged in both directions and
records only the public ClientHello groups/key-share identifiers, ServerHello
selected group and byte counts. It neither terminates TLS nor records keys or
request payloads. The probe requires X25519MLKEM768 in the actual binary's first
key share and S3's selection, plus a completed S3 HTTP response. TLS 1.3, an AES
cipher, a certificate signature, or an image digest alone does not establish PQ
key exchange. The prior diagnostic stopped before forwarding S3's response and
did not establish a verified handshake or HTTP request.

## Rollout and rollback

1. Review and merge the source PR after unit, feature, wasm and both native image
   builds pass. Main CI then publishes and signs the multi-architecture image.
2. In the dependent ontra GitOps PR, replace the existing image pin only with a
   digest built from the merged source. Verify image provenance and both platform
   manifests. Do not deploy a PR image or invent an as-yet-unpublished digest.
3. Merge the reviewed manifest PR and let Argo reconcile normally. Check startup,
   S3 initialization and ordinary service health with read-only observations.
   Qualify the actual workload network path with a non-document, certificate-
   verified handshake diagnostic before claiming production PQ protection.
4. If S3 compatibility or health regresses, revert the image-pin commit in Git and
   let Argo restore the prior reviewed image. Reverting the source PR alone does
   not roll back an already pinned deployment. Do not override Argo or mutate the
   cluster directly.

The larger hybrid ClientHello can expose middlebox/path issues; monitor connection
errors and latency. Classical fallback is intentionally retained. Static S3
credentials versus IRSA is a separate migration and is outside this change.
