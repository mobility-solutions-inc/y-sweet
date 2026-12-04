use super::*;
use rustls::{
    crypto::SupportedKxGroup, pki_types::PrivatePkcs8KeyDer, NamedGroup, ProtocolVersion,
    ServerConfig, ServerConnection, StreamOwned, SupportedProtocolVersion,
};
use std::{
    error::Error,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    thread::{self, JoinHandle},
    time::Duration,
};

type Handshake = Result<(NamedGroup, ProtocolVersion), String>;

// Generate throwaway test keys in memory. No private key fixtures or key logs.
fn server(
    groups: Vec<&'static dyn SupportedKxGroup>,
    versions: &[&'static SupportedProtocolVersion],
) -> (SocketAddr, RootCertStore, JoinHandle<Handshake>) {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = groups;
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (socket, _) = listener.accept().map_err(|e| e.to_string())?;
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let conn = ServerConnection::new(Arc::new(config)).unwrap();
        let mut stream = StreamOwned::new(conn, socket);
        // Reading HTTP proves the client accepted the certificate and completed
        // TLS. Merely observing a ServerHello would not establish either fact.
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).map_err(|e| e.to_string())?;
            request.push(byte[0]);
            assert!(request.len() < 16_384);
        }
        assert!(request.starts_with(b"HEAD / HTTP/1.1\r\n"));
        let group = stream.conn.negotiated_key_exchange_group().unwrap().name();
        let version = stream.conn.protocol_version().unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        Ok((group, version))
    });
    (addr, roots, handle)
}

async fn head(
    client: Client,
    addr: SocketAddr,
    hostname: &str,
) -> reqwest::Result<reqwest::Response> {
    client
        .head(format!("https://{hostname}:{}/", addr.port()))
        .send()
        .await
}

fn test_client(roots: RootCertStore) -> Client {
    builder(roots)
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

#[tokio::test]
async fn prefers_hybrid_even_with_a_classical_process_provider() {
    let mut classical = aws_lc_rs::default_provider();
    classical.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    // None of the production code or other tests installs a global provider.
    classical.install_default().unwrap();
    let (addr, roots, handle) = server(
        aws_lc_rs::default_provider().kx_groups,
        &[&rustls::version::TLS13],
    );
    assert_eq!(
        head(test_client(roots), addr, "localhost")
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        handle.join().unwrap().unwrap(),
        (NamedGroup::X25519MLKEM768, ProtocolVersion::TLSv1_3)
    );
}

#[tokio::test]
async fn falls_back_to_classical_tls13() {
    let (addr, roots, handle) = server(
        vec![aws_lc_rs::kx_group::X25519],
        &[&rustls::version::TLS13],
    );
    assert_eq!(
        head(test_client(roots), addr, "localhost")
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        handle.join().unwrap().unwrap(),
        (NamedGroup::X25519, ProtocolVersion::TLSv1_3)
    );
}

#[tokio::test]
async fn falls_back_to_tls12() {
    let (addr, roots, handle) = server(
        vec![aws_lc_rs::kx_group::X25519],
        &[&rustls::version::TLS12],
    );
    assert_eq!(
        head(test_client(roots), addr, "localhost")
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        handle.join().unwrap().unwrap(),
        (NamedGroup::X25519, ProtocolVersion::TLSv1_2)
    );
}

fn has_certificate_error(error: &reqwest::Error, expected: &str) -> bool {
    let mut source: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(error) = source {
        if let Some(rustls::Error::InvalidCertificate(reason)) =
            error.downcast_ref::<rustls::Error>()
        {
            return format!("{reason:?}").contains(expected);
        }
        source = if let Some(io_error) = error.downcast_ref::<std::io::Error>() {
            io_error.get_ref().map(|inner| inner as &dyn Error)
        } else {
            error.source()
        };
    }
    false
}

#[tokio::test]
async fn rejects_untrusted_certificates() {
    let (addr, _, handle) = server(
        aws_lc_rs::default_provider().kx_groups,
        &[&rustls::version::TLS13],
    );
    // Use exactly the production WebPKI roots and client here.
    let error = head(client(), addr, "localhost").await.unwrap_err();
    assert!(has_certificate_error(&error, "UnknownIssuer"), "{error:?}");
    assert!(handle.join().unwrap().is_err());
}

#[tokio::test]
async fn rejects_wrong_hostnames() {
    let (addr, roots, handle) = server(
        aws_lc_rs::default_provider().kx_groups,
        &[&rustls::version::TLS13],
    );
    let error = head(test_client(roots), addr, "127.0.0.1")
        .await
        .unwrap_err();
    assert!(
        has_certificate_error(&error, "NotValidForName"),
        "{error:?}"
    );
    assert!(handle.join().unwrap().is_err());
}
