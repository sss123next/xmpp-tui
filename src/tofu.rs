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
// Pin decision
// ---------------------------------------------------------------------------

/// Что ответил пин-сторед при проверке сертификата. Только факт: решением
/// занимается [`tofu_gate`], иначе «пропускать или нет» расплывается по веткам
/// вызывающего кода — именно так и появилось молчаливое `Ok` при ошибке БД.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinState {
    /// Сохранённый отпечаток совпал с присланным.
    Match,
    /// В хранилище лежит другой отпечаток — сертификат сменился.
    Mismatch { expected: String, got: String },
    /// Хоста в хранилище не было, отпечаток записан — первый вход.
    Stored,
    /// Хоста не было, и записать отпечаток не удалось.
    StoreFailed { reason: String },
    /// Хранилище не читается: read-only ФС, полный диск, залоченная БД.
    LookupFailed { reason: String },
}

/// Почему TOFU отказал соединению. Текст один и тот же, где бы его ни показали:
/// статус-буфер при отказе probe или журнал при отказе рукопожатия.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TofuFailure {
    Mismatch {
        host: String,
        expected: String,
        got: String,
    },
    StoreUnavailable {
        host: String,
        stage: &'static str,
        reason: String,
    },
}

impl fmt::Display for TofuFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Формулировка оставлена прежней (`PinMismatchError`): по ней
            // ориентируется и человек, и разбор ошибки в UI.
            TofuFailure::Mismatch { expected, got, .. } => {
                write!(f, "server certificate fingerprint mismatch: got {got}")?;
                write!(f, ", expected {expected}")
            }
            TofuFailure::StoreUnavailable { host, stage, reason } => write!(
                f,
                "TOFU: pin store unavailable for {host} ({stage}): {reason}"
            ),
        }
    }
}

impl std::error::Error for TofuFailure {}

impl TofuFailure {
    /// В ошибку rustls. Несовпадение остаётся `InvalidCertificate` — так его
    /// отличают от транспорта; отказ хранилища — общий отказ рукопожатия.
    pub fn into_rustls(self) -> rustls::Error {
        match self {
            TofuFailure::Mismatch { expected, got, .. } => {
                rustls::Error::InvalidCertificate(rustls::CertificateError::Other(
                    rustls::OtherError(Arc::new(PinMismatchError {
                        expected: vec![expected],
                        got,
                    })),
                ))
            }
            other => rustls::Error::General(other.to_string()),
        }
    }
}

/// Ключ, под которым живёт доверие к сертификату: **домен JID**, а не хост, к
/// которому мы стучимся. Им же rustls сверяет имя в сертификате, поэтому
/// `network.server` и SRV-запись меняют только адрес TCP, но не доверие: сертификат
/// обязан быть выпущен на домен учётки (конвенция XMPP — RFC 6120 §13.7).
/// Единственное место, где ключ берётся: раньше `jid.domain()` был написан руками
/// в двух коннекторах, и перекос одной ветки молча разъехал бы пин-стор с
/// проверяемым именем.
pub fn tls_trust_key(jid: &Jid) -> String {
    jid.domain().as_str().to_owned()
}

/// Решение по факту из пин-стора. Возвращает `Err` — рукопожатие обязано
/// оборваться.
pub fn tofu_gate(state: &PinState, host: &str) -> Result<(), TofuFailure> {
    match state {
        // `host` — КЛЮЧ доверия, а не адрес подключения: `build_client` кладёт в
        // верификатор домен JID (`jid.domain()`), тем же именем проверяется и
        // сертификат. При `network.server`/прокси с другим именем запись всё
        // равно лежит под доменом учётки — вот почему в журнале ключ, а не хост.
        PinState::Stored => {
            tracing::info!("TOFU: fingerprint stored under trust key {host}");
            Ok(())
        }
        PinState::Match => Ok(()),
        PinState::Mismatch { expected, got } => Err(TofuFailure::Mismatch {
            host: host.to_owned(),
            expected: expected.clone(),
            got: got.clone(),
        }),
        // Отказ хранилища — не «проверка прошла». В этот момент TOFU просто
        // не существует: на read-only ФС, забитом диске или залоченной БД
        // подмена сертификата оставалась бы непроверяемой, а молчаливое `Ok`
        // делало это нормой (F2, класс CVE-2012-5524).
        PinState::LookupFailed { reason } => Err(TofuFailure::StoreUnavailable {
            host: host.to_owned(),
            stage: "read",
            reason: reason.clone(),
        }),
        PinState::StoreFailed { reason } => Err(TofuFailure::StoreUnavailable {
            host: host.to_owned(),
            stage: "write",
            reason: reason.clone(),
        }),
    }
}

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
            // 4. STARTTLS с пинингом. Имя для проверки сертификата — ключ доверия
            // (`tls_trust_key`), а не хост из `dns`: иначе `network.server`
            // проверил бы сертификат прокси под именем учётки.
            let key = tls_trust_key(jid);
            let (tls_stream, channel_binding) =
                pinned_starttls(xmpp_stream, &key, self.pins.clone()).await?;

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

        // 3. TOFU check / store. Здесь только факты, решение — в `tofu_gate`.
        let history = self.history.lock().map_err(|_| {
            TofuFailure::StoreUnavailable {
                host: self.host.clone(),
                stage: "lock",
                reason: "history lock poisoned".into(),
            }
            .into_rustls()
        })?;

        let state = match history.get_tls_pin(&self.host) {
            Ok(Some(stored)) if stored == fp => PinState::Match,
            Ok(Some(stored)) => PinState::Mismatch {
                expected: stored,
                got: fp.clone(),
            },
            Ok(None) => match history.set_tls_pin(&self.host, &fp) {
                Ok(()) => PinState::Stored,
                Err(e) => PinState::StoreFailed { reason: e.to_string() },
            },
            Err(e) => PinState::LookupFailed { reason: e.to_string() },
        };
        if let Err(failure) = tofu_gate(&state, &self.host) {
            // Рукопожатие рвётся — человек увидит это как отказ соединения, но
            // причину обязан называть и журнал.
            tracing::error!("{failure}");
            return Err(failure.into_rustls());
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "jabber.example.org";

    fn mismatch() -> PinState {
        PinState::Mismatch {
            expected: "sha256:СТАРЫЙ".into(),
            got: "sha256:НОВЫЙ".into(),
        }
    }

    // ── F8: чем ключуется доверие ────────────────────────────────────────────

    /// Замок на инварианте: ключ доверия — домен учётки. Ровно это место в
    /// прошлом описывали с точностью до наоборот («хост подключения»), и тест
    /// нужен, чтобы следующее прочтение не разъехало с кодом.
    #[test]
    fn test_ключ_доверия_это_домен_jid() {
        let jid = "alice@example.org/ноутбук".parse::<Jid>().expect("JID с ресурсом");
        assert_eq!(
            tls_trust_key(&jid),
            "example.org",
            "доверие обязано ключоваться доменом учётки: ни локал-часть, ни \
             ресурс в ключ не входят"
        );
    }

    #[test]
    fn test_ошибка_чтения_хранилища_пинов_отвергает_соединение() {
        let state = PinState::LookupFailed {
            reason: "attempt to write a readonly database".into(),
        };
        assert!(
            tofu_gate(&state, HOST).is_err(),
            "недоступное пин-хранилище — это «мы не проверяли», а не «всё в порядке»"
        );
    }

    #[test]
    fn test_ошибка_записи_пина_отвергает_соединение() {
        let state = PinState::StoreFailed {
            reason: "database or disk is full".into(),
        };
        assert!(
            tofu_gate(&state, HOST).is_err(),
            "незапомненный отпечаток означает, что следующая подмена пройдёт незамеченной"
        );
    }

    #[test]
    fn test_отказ_хранилища_называет_хост() {
        let state = PinState::LookupFailed { reason: "disk full".into() };
        let err = tofu_gate(&state, HOST).unwrap_err();
        assert!(
            err.to_string().contains(HOST),
            "по тексту отказа должно быть понятно, какому серверу не запомнили пин: {err}"
        );
    }

    #[test]
    fn test_отказ_записи_отличается_от_отказа_чтения() {
        let read = tofu_gate(
            &PinState::LookupFailed { reason: "text".into() },
            HOST,
        )
        .unwrap_err()
        .to_string();
        let write = tofu_gate(&PinState::StoreFailed { reason: "text".into() }, HOST)
            .unwrap_err()
            .to_string();
        assert_ne!(
            read, write,
            "читать или писать не удаётся — разные причины и разные чинилки: {read} / {write}"
        );
    }

    #[test]
    fn test_совпавший_пин_принимает_сертификат_как_раньше() {
        assert!(
            tofu_gate(&PinState::Match, HOST).is_ok(),
            "совпавший пин — штатный путь, отказывать он не вправе"
        );
    }

    #[test]
    fn test_первый_увиденный_пин_записан_и_принят() {
        assert!(
            tofu_gate(&PinState::Stored, HOST).is_ok(),
            "первое подключение (отпечаток записан) — штатный путь TOFU"
        );
    }

    #[test]
    fn test_несовпадение_пина_называет_ожидаемый_отпечаток() {
        let err = tofu_gate(&mismatch(), HOST).unwrap_err();
        assert!(
            err.to_string().contains("sha256:СТАРЫЙ"),
            "человек сравнивает сертификат с тем, что помнили: {err}"
        );
    }

    #[test]
    fn test_несовпадение_пина_называет_фактический_отпечаток() {
        let err = tofu_gate(&mismatch(), HOST).unwrap_err();
        assert!(
            err.to_string().contains("sha256:НОВЫЙ"),
            "без присланного отпечатка нечем сравнить: {err}"
        );
    }

    #[test]
    fn test_несовпадение_остаётся_ошибкой_сертификата() {
        let err = tofu_gate(&mismatch(), HOST)
            .unwrap_err()
            .into_rustls();
        assert!(
            matches!(err, rustls::Error::InvalidCertificate(_)),
            "UI различает подмену и транспортную ошибку по типу: {err}"
        );
    }

    #[test]
    fn test_отказ_хранилища_не_притворяется_ошибкой_сертификата() {
        let state = PinState::LookupFailed { reason: "disk full".into() };
        let err = tofu_gate(&state, HOST).unwrap_err().into_rustls();
        assert!(
            !matches!(err, rustls::Error::InvalidCertificate(_)),
            "сломанный диск — не подмена; сваливать их в один тип нельзя: {err}"
        );
    }
}
