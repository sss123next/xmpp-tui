//! TLS certificate pinning for XMPP connections.
//!
//! Когда в `account.network.tls_pins` указаны отпечатки, клиент использует
//! [`PinnedStartTlsConnector`] вместо стандартного `StartTlsServerConnector`.
//! Коннектор повторяет логику STARTTLS, но после штатной проверки цепочки
//! доверия дополнительно сверяет SHA-256 сертификата сервера с переданным
//! списком отпечатков (формат `sha256:<base64>`).

use std::fmt;
use std::sync::{Arc, Mutex};

use futures::{SinkExt, StreamExt};
use sasl::common::ChannelBinding;
use sha2::{Digest, Sha256};
use tokio::io::BufStream;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_xmpp::connect::tls_common::{TlsAsyncStream, TlsStream};
use tokio_xmpp::connect::{DnsConfig, ServerConnector};
use tokio_xmpp::error::{Error, ProtocolError};
use tokio_xmpp::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_xmpp::rustls::{
    self,
    client::{danger::ServerCertVerifier, WebPkiServerVerifier},
    ClientConfig, RootCertStore, SignatureScheme,
};
use tokio_xmpp::xmlstream::{
    initiate_stream, ReadError, StreamHeader, Timeouts, XmppStream, XmppStreamElement,
};
use xmpp_parsers::jid::Jid;

use crate::history::History;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Ошибка несовпадения отпечатка сертификата.
#[derive(Debug)]
pub struct PinMismatchError {
    expected: Vec<String>,
    got: String,
}

impl fmt::Display for PinMismatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "server certificate fingerprint mismatch: got {}",
            self.got
        )?;
        for pin in &self.expected {
            write!(f, ", expected {pin}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PinMismatchError {}

// ---------------------------------------------------------------------------
// Custom verifier
// ---------------------------------------------------------------------------

/// Верификатор, делегирующий chain-проверку `WebPkiServerVerifier`, а после
/// неё проверяющий SHA-256 отпечаток end-entity сертификата по списку `pins`.
#[derive(Debug)]
pub struct PinnedCertVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    pins: Vec<String>,
}

impl PinnedCertVerifier {
    pub fn new(inner: Arc<dyn ServerCertVerifier>, pins: Vec<String>) -> Self {
        Self { inner, pins }
    }
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        // 1. Штатная проверка цепочки доверия.
        self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;

        // 2. Проверка отпечатка.
        check_pin(end_entity, &self.pins)?;

        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Вычислить SHA-256 отпечаток DER-сертификата и сверить со списком.
fn check_pin(cert: &CertificateDer<'_>, pins: &[String]) -> Result<(), rustls::Error> {
    use base64::Engine;
    let hash = Sha256::digest(cert.as_ref());
    let got = format!(
        "sha256:{}",
        base64::engine::general_purpose::STANDARD.encode(hash)
    );

    if pins.iter().any(|p| p == &got) {
        Ok(())
    } else {
        Err(rustls::Error::InvalidCertificate(
            rustls::CertificateError::Other(rustls::OtherError(Arc::new(PinMismatchError {
                expected: pins.to_vec(),
                got,
            }))),
        ))
    }
}

// ---------------------------------------------------------------------------
// Pinned variant of establish_tls_connection
// ---------------------------------------------------------------------------

/// Создаёт rustls `ClientConfig` со стандартными корнями доверия и кастомным
/// верификатором, проверяющим отпечатки.
fn build_pinned_client_config(pins: Vec<String>) -> Result<ClientConfig, rustls::Error> {
    let root_store = root_store_from_system();

    let inner = WebPkiServerVerifier::builder(Arc::new(root_store))
        .build()
        .map_err(|e| rustls::Error::General(format!("TLS verifier build error: {e:?}")))?;
    let verifier = Arc::new(PinnedCertVerifier::new(inner, pins));

    Ok(ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

/// Pinned-аналог `establish_tls_connection` из `tokio_xmpp::connect::tls_common`.
/// Выполняет TLS-рукопожатие с кастомным верификатором, проверяющим отпечатки.
pub async fn pinned_establish_tls_connection<S: TlsAsyncStream>(
    stream: S,
    domain: &str,
    pins: Vec<String>,
) -> Result<(TlsStream<S>, ChannelBinding), Error> {
    let domain = ServerName::try_from(domain.to_owned())
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, e)))?;

    let config = build_pinned_client_config(pins)
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;

    let tls_stream = TlsConnector::from(Arc::new(config))
        .connect(domain, stream)
        .await
        .map_err(Error::Io)?;

    // Channel binding (как в tokio-xmpp connect::tls_common).
    let (_, connection) = tls_stream.get_ref();
    let channel_binding = match connection.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => {
            let data = vec![0u8; 32];
            let data = connection
                .export_keying_material(data, b"EXPORTER-Channel-Binding", None)
                .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;
            ChannelBinding::TlsExporter(data)
        }
        _ => ChannelBinding::None,
    };

    Ok((tls_stream, channel_binding))
}

// ---------------------------------------------------------------------------
// Pinned variant of starttls
// ---------------------------------------------------------------------------

/// Выполняет `<starttls/>` на XmppStream и возвращает TLS-стрим, используя
/// кастомный верификатор с проверкой отпечатков.
pub async fn pinned_starttls<S: TlsAsyncStream>(
    mut stream: XmppStream<BufStream<S>>,
    domain: &str,
    pins: Vec<String>,
) -> Result<(TlsStream<S>, ChannelBinding), Error> {
    use xmpp_parsers::starttls::{Nonza, Proceed, Request};

    stream
        .send(&XmppStreamElement::Starttls(Nonza::Request(Request)))
        .await
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;

    // Ждём <proceed/>.
    loop {
        match stream
            .next()
            .await
            .map(|v| v.map(|v| v.into_read_error()).flatten())
        {
            Some(Ok(XmppStreamElement::Starttls(Nonza::Proceed(Proceed)))) => break,
            Some(Ok(_)) => continue,
            Some(Err(ReadError::SoftTimeout)) => continue,
            Some(Err(ReadError::HardError(e))) => return Err(Error::Io(e)),
            Some(Err(ReadError::ParseError(e))) => {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    e,
                )))
            }
            None | Some(Err(ReadError::StreamFooterReceived)) => return Err(Error::Disconnected),
        }
    }

    let inner_stream = stream.into_inner().into_inner();
    pinned_establish_tls_connection(inner_stream, domain, pins).await
}

// ---------------------------------------------------------------------------
// PinnedStartTlsServerConnector — реализация ServerConnector с пинингом
// ---------------------------------------------------------------------------

/// Коннектор, повторяющий логику `StartTlsServerConnector`, но добавляющий
/// проверку сертификата по SHA-256 отпечаткам.
#[derive(Debug, Clone)]
pub struct PinnedStartTlsConnector {
    dns: DnsConfig,
    pins: Vec<String>,
}

impl PinnedStartTlsConnector {
    pub fn new(dns: DnsConfig, pins: Vec<String>) -> Self {
        Self { dns, pins }
    }
}

impl ServerConnector for PinnedStartTlsConnector {
    type Stream = BufStream<TlsStream<TcpStream>>;

    async fn connect(
        &self,
        jid: &Jid,
        ns: &'static str,
        timeouts: Timeouts,
    ) -> Result<
        (
            tokio_xmpp::xmlstream::PendingFeaturesRecv<Self::Stream>,
            ChannelBinding,
        ),
        Error,
    > {
        // 1. TCP + DNS.
        let tcp_stream = tokio::io::BufStream::new(self.dns.resolve().await?);

        // 2. Первый XML-стрим (plaintext).
        let xmpp_stream = initiate_stream(
            tcp_stream,
            ns,
            StreamHeader {
                to: Some(std::borrow::Cow::Borrowed(jid.domain().as_str())),
                from: None,
                id: None,
            },
            timeouts,
        )
        .await?;

        // 3. Получаем features, проверяем поддержку STARTTLS.
        let (features, xmpp_stream): (_, XmppStream<_>) = xmpp_stream.recv_features().await?;

        if features.can_starttls() {
            // 4. STARTTLS с пинингом.
            let (tls_stream, channel_binding) =
                pinned_starttls(xmpp_stream, jid.domain().as_str(), self.pins.clone()).await?;

            // 5. Второй XML-стрим (TLS).
            Ok((
                initiate_stream(
                    tokio::io::BufStream::new(tls_stream),
                    ns,
                    StreamHeader {
                        to: Some(std::borrow::Cow::Borrowed(jid.domain().as_str())),
                        from: None,
                        id: None,
                    },
                    timeouts,
                )
                .await?,
                channel_binding,
            ))
        } else {
            Err(Error::Protocol(ProtocolError::NoTls))
        }
    }
}

// ---------------------------------------------------------------------------
// TOFU verifier
// ---------------------------------------------------------------------------

/// Верификатор для TOFU: при первом подключении запоминает отпечаток,
/// при последующих — сверяет с сохранённым.
#[derive(Debug)]
pub struct TofuCertVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    host: String,
    history: Arc<Mutex<History>>,
}

impl TofuCertVerifier {
    pub fn new(
        inner: Arc<dyn ServerCertVerifier>,
        host: String,
        history: Arc<Mutex<History>>,
    ) -> Self {
        Self {
            inner,
            host,
            history,
        }
    }
}

impl ServerCertVerifier for TofuCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        // 1. Штатная проверка цепочки доверия.
        self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;

        // 2. Вычисляем отпечаток.
        use base64::Engine;
        let hash = Sha256::digest(end_entity.as_ref());
        let fp = format!(
            "sha256:{}",
            base64::engine::general_purpose::STANDARD.encode(hash)
        );

        // 3. TOFU check / store.
        let history = self
            .history
            .lock()
            .map_err(|_| rustls::Error::General("TOFU: history lock poisoned".into()))?;

        match history.get_tls_pin(&self.host) {
            Ok(Some(stored)) if stored == fp => {
                // OK — fingerprint matches
            }
            Ok(Some(stored)) => {
                // Fingerprint mismatch! Server cert changed.
                return Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::Other(rustls::OtherError(Arc::new(
                        PinMismatchError {
                            expected: vec![stored],
                            got: fp,
                        },
                    ))),
                ));
            }
            Ok(None) => {
                // First connection — store fingerprint.
                if let Err(e) = history.set_tls_pin(&self.host, &fp) {
                    tracing::warn!("TOFU: failed to store pin for {}: {e}", self.host);
                }
            }
            Err(e) => {
                tracing::warn!("TOFU: DB error for {}: {e}", self.host);
                // DB error — still allow connection but log warning.
            }
        }

        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

// ---------------------------------------------------------------------------
// TOFU connector
// ---------------------------------------------------------------------------

/// Коннектор, повторяющий логику `StartTlsServerConnector`, но с TOFU-проверкой
/// сертификата (запоминает отпечаток при первом подключении).
#[derive(Debug, Clone)]
pub struct TofuStartTlsConnector {
    dns: DnsConfig,
    host: String,
    history: Arc<Mutex<History>>,
}

impl TofuStartTlsConnector {
    pub fn new(dns: DnsConfig, host: String, history: Arc<Mutex<History>>) -> Self {
        Self { dns, host, history }
    }
}

impl ServerConnector for TofuStartTlsConnector {
    type Stream = BufStream<TlsStream<TcpStream>>;

    async fn connect(
        &self,
        jid: &Jid,
        ns: &'static str,
        timeouts: Timeouts,
    ) -> Result<
        (
            tokio_xmpp::xmlstream::PendingFeaturesRecv<Self::Stream>,
            ChannelBinding,
        ),
        Error,
    > {
        // 1. TCP + DNS.
        let tcp_stream = tokio::io::BufStream::new(self.dns.resolve().await?);

        // 2. Первый XML-стрим (plaintext).
        let xmpp_stream = initiate_stream(
            tcp_stream,
            ns,
            StreamHeader {
                to: Some(std::borrow::Cow::Borrowed(jid.domain().as_str())),
                from: None,
                id: None,
            },
            timeouts,
        )
        .await?;

        // 3. Получаем features, проверяем поддержку STARTTLS.
        let (features, xmpp_stream): (_, XmppStream<_>) = xmpp_stream.recv_features().await?;

        if features.can_starttls() {
            // 4. STARTTLS-согласование + TLS с TOFU-верификатором.
            let (tls_stream, channel_binding) =
                tofu_starttls(xmpp_stream, &self.host, self.history.clone()).await?;

            // 5. Второй XML-стрим (TLS).
            Ok((
                initiate_stream(
                    tokio::io::BufStream::new(tls_stream),
                    ns,
                    StreamHeader {
                        to: Some(std::borrow::Cow::Borrowed(jid.domain().as_str())),
                        from: None,
                        id: None,
                    },
                    timeouts,
                )
                .await?,
                channel_binding,
            ))
        } else {
            Err(Error::Protocol(ProtocolError::NoTls))
        }
    }
}

/// STARTTLS-согласование с TOFU-проверкой сертификата.
async fn tofu_starttls<S: TlsAsyncStream>(
    mut stream: XmppStream<BufStream<S>>,
    host: &str,
    history: Arc<Mutex<History>>,
) -> Result<(TlsStream<S>, ChannelBinding), Error> {
    use xmpp_parsers::starttls::{Nonza, Proceed, Request};

    stream
        .send(&XmppStreamElement::Starttls(Nonza::Request(Request)))
        .await
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;

    // Ждём <proceed/>.
    loop {
        match stream
            .next()
            .await
            .map(|v| v.map(|v| v.into_read_error()).flatten())
        {
            Some(Ok(XmppStreamElement::Starttls(Nonza::Proceed(Proceed)))) => break,
            Some(Ok(_)) => continue,
            Some(Err(ReadError::SoftTimeout)) => continue,
            Some(Err(ReadError::HardError(e))) => return Err(Error::Io(e)),
            Some(Err(ReadError::ParseError(e))) => {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    e,
                )))
            }
            None | Some(Err(ReadError::StreamFooterReceived)) => return Err(Error::Disconnected),
        }
    }

    let inner_stream = stream.into_inner().into_inner();

    // Строим TLS-конфиг с TOFU-верификатором.
    let root_store = root_store_from_system();
    let inner = WebPkiServerVerifier::builder(Arc::new(root_store))
        .build()
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;
    let verifier = Arc::new(TofuCertVerifier::new(inner, host.to_owned(), history));
    let config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    let domain = ServerName::try_from(host.to_owned())
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, e)))?;

    let tls_stream = TlsConnector::from(Arc::new(config))
        .connect(domain, inner_stream)
        .await
        .map_err(Error::Io)?;

    // Channel binding.
    let (_, connection) = tls_stream.get_ref();
    let channel_binding = match connection.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => {
            let data = vec![0u8; 32];
            let data = connection
                .export_keying_material(data, b"EXPORTER-Channel-Binding", None)
                .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;
            ChannelBinding::TlsExporter(data)
        }
        _ => ChannelBinding::None,
    };

    Ok((tls_stream, channel_binding))
}

/// Вспомогательная: построить `RootCertStore` из системных корней.
fn root_store_from_system() -> RootCertStore {
    let mut root_store = RootCertStore::empty();
    root_store.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    root_store
}

// ---------------------------------------------------------------------------
// TOFU probe — захват отпечатка без сохранения
// ---------------------------------------------------------------------------

/// Верификатор, который перехватывает сертификат сервера во время TLS.
struct ProbeCertVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    captured: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
}

impl std::fmt::Debug for ProbeCertVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeCertVerifier")
            .field("captured", &self.captured)
            .finish_non_exhaustive()
    }
}

impl ProbeCertVerifier {
    fn new(inner: Arc<dyn ServerCertVerifier>) -> (Self, Arc<std::sync::Mutex<Option<Vec<u8>>>>) {
        let captured = Arc::new(std::sync::Mutex::new(None));
        let verifier = Self {
            inner,
            captured: captured.clone(),
        };
        (verifier, captured)
    }
}

impl ServerCertVerifier for ProbeCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        )?;
        *self.captured.lock().unwrap() = Some(end_entity.to_vec());
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Выполнить пробное TLS-соединение к XMPP-серверу и извлечь SHA-256 отпечаток
/// его сертификата. После получения отпечатка соединение закрывается — никакие
/// данные (кроме stream header) не отправляются.
///
/// Используется для TOFU: перед первым подключением показать отпечаток
/// пользователю и спросить подтверждение.
pub async fn tofu_probe_fingerprint(
    dns: DnsConfig,
    jid_domain: &str,
    ns: &'static str,
    timeouts: Timeouts,
) -> Result<String, Error> {
    use base64::Engine;
    use tokio::io::AsyncWriteExt;
    use xmpp_parsers::starttls::{Nonza, Proceed, Request};

    // 1. TCP + DNS.
    let tcp_stream = tokio::io::BufStream::new(dns.resolve().await?);

    // 2. Первый XML-стрим (plaintext).
    let xmpp_stream = initiate_stream(
        tcp_stream,
        ns,
        StreamHeader {
            to: Some(std::borrow::Cow::Borrowed(jid_domain)),
            from: None,
            id: None,
        },
        timeouts,
    )
    .await?;

    // 3. Получаем features, проверяем поддержку STARTTLS.
    let (features, mut xmpp_stream): (_, XmppStream<_>) = xmpp_stream.recv_features().await?;

    if !features.can_starttls() {
        return Err(Error::Protocol(ProtocolError::NoTls));
    }

    // 4. STARTTLS request.
    xmpp_stream
        .send(&XmppStreamElement::Starttls(Nonza::Request(Request)))
        .await
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;

    // 5. Ждём <proceed/>.
    loop {
        match xmpp_stream
            .next()
            .await
            .map(|v| v.map(|v| v.into_read_error()).flatten())
        {
            Some(Ok(XmppStreamElement::Starttls(Nonza::Proceed(Proceed)))) => break,
            Some(Ok(_)) => continue,
            Some(Err(ReadError::SoftTimeout)) => continue,
            Some(Err(ReadError::HardError(e))) => return Err(Error::Io(e)),
            Some(Err(ReadError::ParseError(e))) => {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    e,
                )))
            }
            None | Some(Err(ReadError::StreamFooterReceived)) => return Err(Error::Disconnected),
        }
    }

    let inner_stream = xmpp_stream.into_inner().into_inner();

    // 6. TLS-рукопожатие с ProbeCertVerifier.
    let root_store = root_store_from_system();
    let inner = WebPkiServerVerifier::builder(Arc::new(root_store))
        .build()
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;
    let (probe_verifier, captured) = ProbeCertVerifier::new(inner);
    let verifier = Arc::new(probe_verifier);
    let config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    let domain = ServerName::try_from(jid_domain.to_owned())
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, e)))?;

    let tls_stream = TlsConnector::from(Arc::new(config))
        .connect(domain, inner_stream)
        .await
        .map_err(Error::Io)?;

    // 7. Извлекаем захваченный сертификат и считаем отпечаток.
    let cert_der = captured.lock().unwrap().take().ok_or_else(|| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            "TOFU probe: no certificate captured during TLS handshake",
        ))
    })?;

    let hash = Sha256::digest(&cert_der);
    let fp = format!(
        "sha256:{}",
        base64::engine::general_purpose::STANDARD.encode(hash)
    );

    // 8. Закрываем соединение — ничего, кроме stream header и STARTTLS, не
    //    отправлено.
    drop(tls_stream);

    Ok(fp)
}
