//! Конфигурация приложения — TOML со strict-валидацией.

use serde::Deserialize;
use std::path::PathBuf;

/// Корневая конфигурация.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub control: ControlConfig,
    #[serde(default)]
    pub secrets: SecretsConfig,
    #[serde(default)]
    pub account: Vec<AccountConfig>,
}

/// Настройки UI (M0 — минимум).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    #[serde(default = "default_roster_width")]
    pub roster_width: u16,
    #[serde(default)]
    pub tab_bar: TabBarConfig,
    #[serde(default)]
    pub mouse: MouseConfig,
    #[serde(default)]
    pub spelling: SpellingConfig,
    /// OSC 777-тосты, когда терминал не в фокусе.
    #[serde(default)]
    pub notifications: NotificationsConfig,
    /// Имя цветовой темы (edge / dark / light).
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Отправка настроения (XEP-0107). По умолчанию выключено — только приём.
    #[serde(default)]
    pub send_mood: bool,
    /// Живые сообщения от тех, кого нет в ростере, не заводят вкладку чата, а
    /// копятся в специальной вкладке «Strangers». Вкладки нет, пока парковать
    /// некого: она заводится с первым незнакомцем и закрывается, когда список
    /// пуст. Чат, открытый вручную, и свои копии под правило не попадают.
    #[serde(default = "default_strangers_tab")]
    pub strangers_tab: bool,
    /// Показывать дату в временных метках сообщений.
    #[serde(default = "default_show_dates")]
    pub show_dates: bool,
    /// Формат даты: "time" (HH:MM), "datetime" (YYYY-MM-DD HH:MM),
    /// "date" (YYYY-MM-DD), "iso" (RFC 3339), "relative" (Today/Yesterday/…).
    #[serde(default = "default_date_format")]
    pub date_format: String,
    /// Автоподгрузка истории при активации буфера (минут; 0 = отключено).
    #[serde(default = "default_history_auto_load")]
    pub history_auto_load_minutes: u64,
    /// Автозаполнение пробелов в истории (дни; 0 = отключено).
    /// При активации буфера, если `oldest_stamp` старше этого порога,
    /// запускается forward-fill MAM для догрузки сообщений между известными
    /// временными границами.
    #[serde(default = "default_history_gap_fill_days")]
    pub history_gap_fill_days: u64,
    /// Шаг forward-fill (дни). Диапазон между `oldest_stamp` и `now`
    /// разбивается на сегменты этого размера; каждый сегмент запрашивается
    /// отдельным MAM-запросом. RSM-пагинация догружает остаток в рамках
    /// одного сегмента, если сообщений больше 50. 1 = ежедневные сегменты,
    /// 7 = еженедельные.
    #[serde(default = "default_history_gap_fill_step_days")]
    pub history_gap_fill_step_days: u64,
    /// Минимальный интервал между рендерами в простое (мс; 0 = каждый тик).
    /// Рендер также триггерится XMPP-событиями и действиями пользователя.
    /// При потере фокуса терминалом интервал автоматически увеличивается в 10×.
    #[serde(default = "default_render_idle_ms")]
    pub render_idle_ms: u64,
    /// Максимум строк в буфере чата (0 = значение по умолчанию 2000).
    /// При превышении самые старые сообщения автоматически отрезаются.
    /// Уменьшение лимита применяется мгновенно ко всем открытым буферам.
    #[serde(default = "default_max_buffer_lines")]
    pub max_buffer_lines: usize,
    /// Максимальный размер тела сообщения в байтах.
    /// Сообщения длиннее этого значения автоматически разбиваются на несколько
    /// станз с последовательной отправкой. 0 = без лимита (не рекомендуется).
    #[serde(default = "default_max_message_size")]
    pub max_message_size: usize,
    /// Максимальная высота поля ввода в процентах от высоты терминала.
    /// При вводе многострочного текста поле расширяется до этого предела.
    /// 1-99, по умолчанию 30.
    #[serde(default = "default_input_expand_pct")]
    pub input_expand_pct: u16,
    /// Модификатор для вставки новой строки (Enter + modifier):
    /// `"shift"` (по умолчанию), `"alt"`, `"ctrl"`.
    /// Полезно под tmux, где Shift+Enter неотличим от обычного Enter.
    #[serde(default)]
    pub newline_modifier: NewlineModifier,
    /// Настройки статуса (presence show + status text).
    #[serde(default)]
    pub status: StatusConfig,
    /// Настройки настроения (XEP-0107).
    #[serde(default)]
    pub mood: MoodConfig,
    /// Что делают жесты прокрутки: колесо и стрелки.
    #[serde(default)]
    pub keys: KeysConfig,
    /// Язык интерфейса: `ru` (исходник), `en`, `zh` — или `auto`, тогда берётся
    /// из переменных окружения (`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`), а
    /// если и там ничего знакомого — из `ru`. Неизвестное значение печатает
    /// предупреждение и оставляет `auto`. Меняется на лету командой `/lang`.
    #[serde(default = "default_language")]
    pub language: String,
}

/// Действие, назначаемое на жест прокрутки (`ui.keys.*`).
///
/// Список конечный и нарочно короткий: полный keymap с парсером клавиш
/// потребовал бы разбора `C-S-PgUp` в конфиге и обещал бы человеку связки,
/// которые терминал физически не передаёт (xterm не различает `Shift+Enter` и
/// `Enter`, tmux без `mouse` не передаёт колесо вовсе). Здесь же конфиг
/// отвечает ровно на вопрос «что делает этот жест», а жестов, у которых есть
/// осмысленный выбор, ровно пять.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollAction {
    /// Лента чата: страница — на высоту панели, стрелки и колесо — построчно.
    Chat,
    /// Прогулка по собственной истории ввода (↑ подставляет ранее отправленное).
    History,
    /// Переключение вкладок.
    Buffer,
    /// Отдать жест полю ввода — каретка ходит по строкам черновика.
    /// Понятно только стрелкам; колесу означает то же, что `none`.
    Caret,
    /// Ничего: жест съедается и не двигает интерфейс.
    None,
}

/// Куда уходит жест прокрутки. Знак (вверх/вниз, PageUp/PageDown) берётся из
/// самого жеста — в конфиге он только удваивал бы записи и плодил рассогласования
/// («PageUp в историю, PageDown в ленту»).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysConfig {
    /// Колесо мыши над лентой чата, без модификаторов.
    #[serde(default = "default_keys_wheel")]
    pub wheel: ScrollAction,
    /// Колесо мыши над лентой чата с зажатым Ctrl.
    #[serde(default = "default_keys_ctrl_wheel")]
    pub ctrl_wheel: ScrollAction,
    /// PageUp / PageDown без модификаторов (`Ctrl+PageUp/PageDown` — всегда
    /// вкладки, этой настройкой не переопределяются).
    #[serde(default = "default_keys_page")]
    pub page: ScrollAction,
    /// Стрелка ↑.
    #[serde(default = "default_keys_up")]
    pub up: ScrollAction,
    /// Стрелка ↓.
    #[serde(default = "default_keys_down")]
    pub down: ScrollAction,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            wheel: default_keys_wheel(),
            ctrl_wheel: default_keys_ctrl_wheel(),
            page: default_keys_page(),
            up: default_keys_up(),
            down: default_keys_down(),
        }
    }
}

fn default_keys_wheel() -> ScrollAction {
    ScrollAction::Chat
}
fn default_keys_ctrl_wheel() -> ScrollAction {
    ScrollAction::History
}
fn default_keys_page() -> ScrollAction {
    ScrollAction::Chat
}
fn default_keys_up() -> ScrollAction {
    ScrollAction::History
}
fn default_keys_down() -> ScrollAction {
    ScrollAction::History
}

/// Модификатор для вставки новой строки в поле ввода.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum NewlineModifier {
    #[default]
    Shift,
    Alt,
    Ctrl,
}

/// Настройки статуса присутствия (presence show + status text).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusConfig {
    /// Сохранять статус при выходе и восстанавливать при запуске.
    #[serde(default = "default_status_save_on_exit")]
    pub save_on_exit: bool,
    /// Фиксированный show при старте: "chat", "away", "dnd", "xa".
    /// Если save_on_exit включён и есть сохранённое значение —
    /// используется оно, иначе этот default.
    #[serde(default = "default_status_show")]
    pub default_show: String,
    /// Фиксированный статус-текст при старте.
    #[serde(default)]
    pub default_status: String,
}

impl Default for StatusConfig {
    fn default() -> Self {
        Self {
            save_on_exit: default_status_save_on_exit(),
            default_show: default_status_show(),
            default_status: String::new(),
        }
    }
}

fn default_status_save_on_exit() -> bool {
    true
}
fn default_status_show() -> String {
    "chat".into()
}

/// Настройки настроения (XEP-0107).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoodConfig {
    /// Сохранять настроение при выходе и восстанавливать при запуске.
    #[serde(default = "default_mood_save_on_exit")]
    pub save_on_exit: bool,
    /// Фиксированное настроение при старте (имя mood, напр. "happy").
    /// Если save_on_exit включён и есть сохранённое значение —
    /// используется оно, иначе этот default.
    #[serde(default)]
    pub default_mood: String,
    /// Текст настроения при старте.
    #[serde(default)]
    pub default_mood_text: String,
}

impl Default for MoodConfig {
    fn default() -> Self {
        Self {
            save_on_exit: default_mood_save_on_exit(),
            default_mood: String::new(),
            default_mood_text: String::new(),
        }
    }
}

fn default_mood_save_on_exit() -> bool {
    true
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            roster_width: default_roster_width(),
            tab_bar: TabBarConfig::default(),
            mouse: MouseConfig::default(),
            spelling: SpellingConfig::default(),
            notifications: NotificationsConfig::default(),
            theme: default_theme(),
            send_mood: false,
            strangers_tab: default_strangers_tab(),
            show_dates: default_show_dates(),
            date_format: default_date_format(),
            history_auto_load_minutes: default_history_auto_load(),
            history_gap_fill_days: default_history_gap_fill_days(),
            history_gap_fill_step_days: default_history_gap_fill_step_days(),
            render_idle_ms: default_render_idle_ms(),
            max_buffer_lines: default_max_buffer_lines(),
            max_message_size: default_max_message_size(),
            input_expand_pct: default_input_expand_pct(),
            newline_modifier: NewlineModifier::default(),
            status: StatusConfig::default(),
            mood: MoodConfig::default(),
            keys: KeysConfig::default(),
            language: default_language(),
        }
    }
}

/// Язык по умолчанию — `auto`: пока человек не высказался, клиент слушает его
/// собственную локаль, а не навязывает русский.
fn default_language() -> String {
    "auto".to_string()
}

fn default_input_expand_pct() -> u16 {
    30
}

fn default_show_dates() -> bool {
    true
}
/// Вкладка незнакомцев включена по умолчанию: сообщение от человека, которого
/// нет в ростере, раньше заводило полноценную вкладку чата, и лента вкладок
/// разрасталась от каждого спам-бота. Выключить — `strangers_tab = false`.
fn default_strangers_tab() -> bool {
    true
}
fn default_date_format() -> String {
    "iso".into()
}
fn default_history_auto_load() -> u64 {
    0
}
fn default_history_gap_fill_days() -> u64 {
    7
}
fn default_history_gap_fill_step_days() -> u64 {
    1
}
fn default_render_idle_ms() -> u64 {
    200
}
fn default_max_buffer_lines() -> usize {
    2000
}
fn default_max_message_size() -> usize {
    50_000
} // 50 KiB

fn default_theme() -> String {
    "edge".into()
}

/// Настройки мыши.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct MouseConfig {
    /// Включить обработку мыши.
    #[serde(default = "default_mouse_enabled")]
    pub enabled: bool,
    /// Строк за одно событие колеса.
    #[serde(default = "default_mouse_scroll_lines")]
    pub scroll_lines: u16,
    /// Включить контекстное меню по правому клику.
    #[serde(default = "default_mouse_right_click_menu")]
    pub right_click_menu: bool,
    /// Команда для открытия URL (с подстановкой {url}).
    #[serde(default)]
    pub url_open_cmd: Vec<String>,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            enabled: default_mouse_enabled(),
            scroll_lines: default_mouse_scroll_lines(),
            right_click_menu: default_mouse_right_click_menu(),
            url_open_cmd: Vec::new(),
        }
    }
}

fn default_mouse_enabled() -> bool {
    true
}
fn default_mouse_scroll_lines() -> u16 {
    3
}
fn default_mouse_right_click_menu() -> bool {
    true
}

/// Настройки tab bar.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabBarConfig {
    /// Включить tab bar.
    #[serde(default = "default_tab_bar_enabled")]
    pub enabled: bool,
}

impl Default for TabBarConfig {
    fn default() -> Self {
        Self {
            enabled: default_tab_bar_enabled(),
        }
    }
}

fn default_tab_bar_enabled() -> bool {
    true
}

fn default_roster_width() -> u16 {
    26
}

/// Настройки управляющего сокета.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlConfig {
    /// Включить управляющий сокет.
    #[serde(default = "default_control_enabled")]
    pub enabled: bool,
    /// Путь к Unix-сокету (POSIX). Если не задан —
    /// `$XDG_DATA_HOME/xmpp-tui/<jid>/socket`, то есть сокет свой на каждый
    /// аккаунт (`control::default_socket_path_for`).
    #[serde(default)]
    pub socket_path: Option<String>,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            enabled: default_control_enabled(),
            socket_path: None,
        }
    }
}

fn default_control_enabled() -> bool {
    false
}

/// Настройки спелл-чекера.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpellingConfig {
    #[serde(default = "default_spelling_enabled")]
    pub enabled: bool,
    #[serde(default = "default_spelling_lang")]
    pub lang: String,
    #[serde(default = "default_spelling_custom_dict")]
    pub custom_dict: bool,
    #[serde(default = "default_spelling_check_commands")]
    pub check_commands: bool,
}

impl Default for SpellingConfig {
    fn default() -> Self {
        Self {
            enabled: default_spelling_enabled(),
            lang: default_spelling_lang(),
            custom_dict: default_spelling_custom_dict(),
            check_commands: default_spelling_check_commands(),
        }
    }
}

fn default_spelling_enabled() -> bool {
    false
}
fn default_spelling_lang() -> String {
    "en_US".into()
}
fn default_spelling_custom_dict() -> bool {
    true
}
fn default_spelling_check_commands() -> bool {
    false
}

/// OSC 777-тосты, когда терминал не в фокусе.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationsConfig {
    /// Тосты вообще. `/notify` переключает этот флаг на ходу; режим комнат он
    /// не трогает — выключенный тумблер глушит и обращения.
    #[serde(default = "default_notifications_enabled")]
    pub enabled: bool,
    /// Комнатные реплики. `mentions` — только когда обратились к нам; `all` —
    /// на каждое сообщение комнаты, то есть поведение клиента до 2026-12-21.
    #[serde(default = "default_notifications_muc")]
    pub muc: MucNotify,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            enabled: default_notifications_enabled(),
            muc: default_notifications_muc(),
        }
    }
}

/// Режим тостов в MUC. Значение из перечисления: опечатка обязана ломать старт,
/// а не означать молча один из режимов.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum MucNotify {
    /// На каждую реплику комнаты.
    All,
    /// Только когда в теле назвали ник, под которым мы вошли в комнату, или
    /// адрес рассылки (`@all`, `@here`).
    #[default]
    Mentions,
}

fn default_notifications_enabled() -> bool {
    true
}
fn default_notifications_muc() -> MucNotify {
    MucNotify::Mentions
}

/// Аккаунт XMPP.
///
/// Порядок SASL-механизмов и Stream Management не настраиваются — их выбирает
/// tokio-xmpp: SCRAM-SHA-256 → SCRAM-SHA-1 → PLAIN → ANONYMOUS из
/// предложенного сервером, а SM включается всегда, если сервер умеет (кросс-
/// сессионный resume ему не отдан). Секций `auth` и `sm` в схеме нет намеренно:
/// конфиг, который их просит, должен падать на старте, а не делать вид.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountConfig {
    pub jid: String,
    pub password_command: Vec<String>,
    /// Ресурс для bind; без него ресурс выбирает сервер.
    #[serde(default)]
    pub resource: Option<String>,
    /// Ник по умолчанию для входа в комнату: `/join room@conf` без
    /// аргумента-ника. Названный в команде ник всегда важнее; важнее него —
    /// только ник закладки этой комнаты (XEP-0402: закладка про одну комнату,
    /// этот ключ — про все сразу). Когда не задан ни там ни там — логин
    /// аккаунта (локал-часть `jid`), и лишь без него `xmpp-tui`. Разрешает
    /// порядок `resolve_muc_nick` (`src/xmpp.rs`) — единственный, кто видит
    /// это значение.
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub mam: MamConfig,
    #[serde(default)]
    pub openpgp: OxConfig,
    #[serde(default)]
    pub bookmarks: BookmarksConfig,
    #[serde(default)]
    pub upload: UploadConfig,
}

/// Настройки файлообмена (HTTP Upload / IBB).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadConfig {
    /// HTTP Upload service JID. Если не задан — ищем через disco#items.
    #[serde(default)]
    pub service: Option<String>,
    /// HTTP Upload включен (disco + slot request).
    #[serde(default = "default_upload_enabled")]
    pub enabled: bool,
    /// In-Band Bytestreams (XEP-0047) включен.
    #[serde(default = "default_ibb_enabled")]
    pub ibb_enabled: bool,
    /// Block-size для IBB (1-65535).
    #[serde(default = "default_ibb_block_size")]
    pub ibb_block_size: u16,
    /// Максимальный размер файла для IBB (байт; 0 = без лимита).
    #[serde(default = "default_ibb_max_size")]
    pub ibb_max_size: u64,
    /// Локальный кап на размер файла для `/upload` (байт; 0 = без локального
    /// капа). Проверяется **до** чтения файла в память — иначе «кап» уже ничего
    /// не ограничивает: байты заняли RAM до первого вопроса. Лимит, объявленный
    /// самим upload-компонентом, строже этого значения не отменяет: действует
    /// более тесный из двух.
    #[serde(default = "default_upload_max_size")]
    pub max_size: u64,
    /// SOCKS5 Bytestreams (XEP-0065): `/ft s5b` через серверный прокси
    /// (`mod_proxy65`/`mod_s5b_proxy`). Локальный кап — общий `max_size`.
    /// Входящие сессии — отдельный рубеж доверия: переменная `FT_S5B_ACCEPT`.
    #[serde(default = "default_s5b_enabled")]
    pub s5b_enabled: bool,
}

impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            service: None,
            enabled: default_upload_enabled(),
            ibb_enabled: default_ibb_enabled(),
            ibb_block_size: default_ibb_block_size(),
            ibb_max_size: default_ibb_max_size(),
            max_size: default_upload_max_size(),
            s5b_enabled: default_s5b_enabled(),
        }
    }
}

fn default_upload_enabled() -> bool {
    true
}
fn default_ibb_enabled() -> bool {
    true
}
fn default_ibb_block_size() -> u16 {
    4096
}
fn default_ibb_max_size() -> u64 {
    10_485_760
} // 10 MiB
fn default_s5b_enabled() -> bool {
    true
}

/// 50 МиБ — та граница, о которой `/upload` раньше только предупреждал уже
/// после чтения файла; с 2026-12-25 это отказ до чтения.
fn default_upload_max_size() -> u64 {
    50 * 1024 * 1024
}

/// Параметры сети.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    /// Хост вместо SRV-запроса `_xmpp-client._tcp` домена JID.
    #[serde(default)]
    pub server: Option<String>,
    /// Порт: без `server` — запасной порт при неудачном SRV, с `server` — порт
    /// соединения (по умолчанию 5222).
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default = "default_tls")]
    pub tls: TlsPolicy,
    /// SHA-256 отпечатки сертификата (certificate pinning).
    ///
    /// Если список непуст, клиент отклоняет TLS-соединение, если сертификат
    /// сервера не совпадает ни с одним из перечисленных отпечатков.
    /// Формат: `sha256:<base64>` (стандартный HPKP-формат).
    ///
    /// Чтобы узнать отпечаток, подключитесь без пингов и выполните команду
    /// `/tls-pin` или посмотрите предупреждение в статус-буфере.
    #[serde(default)]
    pub tls_pins: Vec<String>,
    /// TOFU (Trust On First Use): автоматически запоминать отпечаток
    /// сертификата при первом подключении и проверять при последующих.
    #[serde(default)]
    pub tls_tofu: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            server: None,
            port: None,
            tls: default_tls(),
            tls_pins: Vec::new(),
            tls_tofu: false,
        }
    }
}

/// Политика TLS (`account.network.tls`).
///
/// `required` — это поведение самого коннектора: `StartTlsServerConnector`
/// обрывает соединение с `ProtocolError::NoTls`, если сервер не предложил
/// STARTTLS. `opportunistic` сегодня даёт то же самое — незашифрованного
/// съезда у стека нет, и клиент пишет об этом в статус-буфер, чтобы расхождение
/// не оставалось тайной. `disabled` — plaintext (`insecure-tcp`): логин и
/// переписка идут открытым текстом, о чем клиент тоже сообщает в статус-буфер.
#[derive(Debug, Deserialize)]
pub enum TlsPolicy {
    #[serde(rename = "required")]
    Required,
    #[serde(rename = "opportunistic")]
    Opportunistic,
    #[serde(rename = "disabled")]
    Disabled,
}

fn default_tls() -> TlsPolicy {
    TlsPolicy::Required
}

/// Настройки MAM (XEP-0313).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MamConfig {
    #[serde(default = "default_mam_enabled")]
    pub enabled: bool,
    #[serde(default = "default_mam_max")]
    pub max_stanzas: u32,
    /// Жёстко задать нижнюю границу выборки (дата XEP-0082, напр.
    /// `2026-12-01T00:00:00Z`). Задаётся вручную для разовой выгрузки; если не
    /// задан или не разобран, граница считается из `overlap_minutes`.
    #[serde(default)]
    pub since: Option<String>,
    /// Запас к точке докачки после reconnect/рестарта: архив просим с момента
    /// последнего сохранённого сообщения минус столько минут. Заполняет окно,
    /// в которое станзы пришли, но до базы не дошли (SM-resume нам недоступен,
    /// см. `History::save_sm_state`). Слишком большой запас — лишние строки
    /// при каждой переподключении (дубликаты отсекаются по id, но трафик растёт).
    #[serde(default = "default_mam_overlap")]
    pub overlap_minutes: u32,
    /// Писать ли комнатные сообщения в историю (XEP-0045). По умолчанию нет:
    /// иначе MUC-флуд занимает FTS5-индекс и всплывает в `/search` по личному
    /// разговору. Отключённый флаг не влияет на показ — только на запись в БД.
    #[serde(default = "default_mam_log_muc")]
    pub log_muc: bool,
    /// Минимальное количество сообщений, которое надо загрузить через MAM
    /// при скроллинге вверх (расширение окна). 0 = отключено (одна пачка).
    #[serde(default)]
    pub min_messages: u32,
}

impl Default for MamConfig {
    fn default() -> Self {
        Self {
            enabled: default_mam_enabled(),
            max_stanzas: default_mam_max(),
            since: None,
            overlap_minutes: default_mam_overlap(),
            log_muc: default_mam_log_muc(),
            min_messages: 0,
        }
    }
}

fn default_mam_enabled() -> bool {
    true
}
fn default_mam_max() -> u32 {
    1000
}
fn default_mam_overlap() -> u32 {
    30
}
fn default_mam_log_muc() -> bool {
    false
}

/// Режим шифрования исходящих 1-на-1 (`account.openpgp.encrypt`).
///
/// Дефолт — `off`: обновление клиента не должно включать шифрование само, у
/// собеседника может не быть ключа, а молча зашифрованное ему сообщение читает
/// только он.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum OxEncryptMode {
    /// Только подпись, как раньше.
    #[default]
    #[serde(rename = "off")]
    Off,
    /// Шифровать, если ключ собеседника есть; нет ключа — открыть текст.
    #[serde(rename = "auto")]
    Auto,
    /// Шифровать всегда: без ключа собеседника сообщение не уходит вовсе.
    #[serde(rename = "always")]
    Always,
}

/// Настройки OpenPGP (XEP-0373).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OxConfig {
    /// Включить OX: подписывать исходящие сообщения и проверять входящие.
    #[serde(default)]
    pub enabled: bool,
    /// Автоматически публиковать публичный ключ через PEP при подключении.
    #[serde(default)]
    pub auto_publish: bool,
    /// Шифровать тело исходящих 1-на-1: `"off" | "auto" | "always"`.
    #[serde(default)]
    pub encrypt: OxEncryptMode,
}

/// Настройки PEP-букмарков (XEP-0402).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarksConfig {
    /// Автоматически входить в комнаты с `autojoin = true`.
    #[serde(default = "default_bookmarks_autojoin")]
    pub autojoin: bool,
}

impl Default for BookmarksConfig {
    fn default() -> Self {
        Self {
            autojoin: default_bookmarks_autojoin(),
        }
    }
}

fn default_bookmarks_autojoin() -> bool {
    true
}

/// Настройки хранилища секретов.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretsConfig {
    #[serde(default = "default_secrets_store")]
    pub store: String,
    #[serde(default)]
    pub builtin_master_command: Vec<String>,
}

impl Default for SecretsConfig {
    fn default() -> Self {
        Self {
            store: default_secrets_store(),
            builtin_master_command: Vec::new(),
        }
    }
}

fn default_secrets_store() -> String {
    "auto".into()
}

impl Config {
    /// Загрузить конфиг из стандартного пути.
    ///
    /// Возвращает `Ok(None)`, если файл не найден — это не ошибка,
    /// а сигнал для вызывающей стороны вывести подсказку.
    /// Возвращает `Err(…)` при проблемах с чтением или парсингом.
    pub fn load() -> color_eyre::Result<Option<Self>> {
        let path = config_path()?;
        match std::fs::read_to_string(&path) {
            Ok(data) => {
                let cfg: Config = toml::from_str(&data)
                    .map_err(|e| color_eyre::eyre::eyre!("Config parse error in {path:?}: {e}"))?;
                Ok(Some(cfg))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(color_eyre::eyre::eyre!("Cannot read config {path:?}: {e}")),
        }
    }
}

pub fn config_path() -> color_eyre::Result<PathBuf> {
    config_path_inner(None)
}

/// Внутренняя версия с возможностью переопределить XDG_CONFIG_HOME (для тестов).
pub(crate) fn config_path_inner(
    override_xdg: Option<&std::path::Path>,
) -> color_eyre::Result<PathBuf> {
    if let Some(base) = override_xdg {
        return Ok(base.join("xmpp-tui").join("config.toml"));
    }
    // `xdg_dir`, а не `env::var(..).is_ok()`: пустой `XDG_CONFIG_HOME` — это
    // «не задан» (XDG Base Directory). С пустой переменной путь превращался в
    // `xmpp-tui/config.toml`, конфиг искался в директории запуска, а настоящий
    // в `~/.config` объявлялся отсутствующим.
    let base = crate::xdg_dir("XDG_CONFIG_HOME", ".config")
        .ok_or_else(|| color_eyre::eyre::eyre!("Neither $XDG_CONFIG_HOME nor $HOME is set"))?;
    Ok(base.join("xmpp-tui").join("config.toml"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // Config parsing
    // -----------------------------------------------------------------------

    #[test]
    fn test_minimal_config() {
        let toml_str = r#"
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("valid minimal config");
        assert_eq!(cfg.account.len(), 1);
        assert_eq!(cfg.account[0].jid, "user@example.org");
        assert_eq!(
            cfg.account[0].password_command,
            vec!["secret-tool", "lookup", "xmpp", "user"]
        );
        // Default values
        assert_eq!(cfg.ui.roster_width, 26);
        assert!(cfg.account[0].resource.is_none());
        assert!(cfg.account[0].network.server.is_none());
        assert!(cfg.account[0].network.port.is_none());
        assert!(matches!(cfg.account[0].network.tls, TlsPolicy::Required));
    }

    #[test]
    fn test_full_config() {
        let toml_str = r#"
[ui]
roster_width = 30

[[account]]
jid = "work@xmpp.example"
password_command = ["cat", "/tmp/pwd"]
resource = "laptop"
nick = "John"

[account.network]
server = "xmpp.example.com"
port = 5223
tls = "opportunistic"

[account.mam]
max_stanzas = 50
log_muc = true
"#;
        let cfg: Config = toml::from_str(toml_str).expect("valid full config");
        assert_eq!(cfg.ui.roster_width, 30);
        assert_eq!(cfg.account.len(), 1);
        let a = &cfg.account[0];
        assert_eq!(a.jid, "work@xmpp.example");
        assert_eq!(a.resource.as_deref(), Some("laptop"));
        assert_eq!(a.nick.as_deref(), Some("John"));
        assert_eq!(a.network.server.as_deref(), Some("xmpp.example.com"));
        assert_eq!(a.network.port, Some(5223));
        assert!(matches!(a.network.tls, TlsPolicy::Opportunistic));
        assert_eq!(a.mam.max_stanzas, 50);
        assert!(a.mam.log_muc);
    }

    #[test]
    fn test_multiple_accounts() {
        let toml_str = r#"
[[account]]
jid = "a@example.org"
password_command = ["cmd", "a"]

[[account]]
jid = "b@example.org"
password_command = ["cmd", "b"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("multi-account config");
        assert_eq!(cfg.account.len(), 2);
        assert_eq!(cfg.account[0].jid, "a@example.org");
        assert_eq!(cfg.account[1].jid, "b@example.org");
    }

    #[test]
    fn test_no_accounts_is_valid() {
        let toml_str = r#"[ui]
roster_width = 30
"#;
        let cfg: Config = toml::from_str(toml_str).expect("config without accounts is valid");
        assert!(cfg.account.is_empty());
        assert_eq!(cfg.ui.roster_width, 30);
    }

    #[test]
    fn test_invalid_jid_type() {
        let toml_str = r#"
[[account]]
jid = 42
password_command = ["cmd"]
"#;
        let result: Result<Config, toml::de::Error> = toml::from_str(toml_str);
        assert!(result.is_err());
    }

    #[test]
    fn test_missing_password_command() {
        let toml_str = r#"
[[account]]
jid = "u@example.org"
"#;
        let result: Result<Config, toml::de::Error> = toml::from_str(toml_str);
        // password_command has no default -> must be present
        assert!(result.is_err());
    }

    #[test]
    fn test_unknown_tls_policy() {
        let toml_str = r#"
[[account]]
jid = "u@example.org"
password_command = ["cmd"]

[account.network]
tls = "super-duper"
"#;
        let result: Result<Config, toml::de::Error> = toml::from_str(toml_str);
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // Default values
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_defaults() {
        let ui = UiConfig::default();
        assert_eq!(ui.roster_width, 26);
        assert!(ui.tab_bar.enabled);
        assert!(!ui.spelling.enabled);
        assert_eq!(ui.spelling.lang, "en_US");
        assert!(ui.spelling.custom_dict);
        assert!(!ui.spelling.check_commands);
        assert!(!ui.send_mood, "send_mood should default to false");
    }

    #[test]
    fn test_tab_bar_config_enabled() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str(
            r#"
        [ui]
        [ui.tab_bar]
        enabled = false
        "#,
        )
        .expect("tab_bar config");
        assert!(!w.ui.tab_bar.enabled);
    }

    #[test]
    fn test_tab_bar_config_default() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str("[ui]").expect("ui defaults");
        assert!(w.ui.tab_bar.enabled);
    }

    /// Дефолты жестов: колесо — лента, Ctrl+колесо и стрелки — история ввода.
    /// Дефолт обязан совпасть с тем, что код делает и без конфига: человек, не
    /// читавший OPTIONS.md, не должен получить один жест в примере конфига и
    /// другой — в живом клиенте.
    #[test]
    fn test_scroll_key_defaults() {
        let ui = UiConfig::default();
        assert_eq!(ui.keys.wheel, ScrollAction::Chat, "колесо — ленте");
        assert_eq!(
            ui.keys.ctrl_wheel,
            ScrollAction::History,
            "прогулка по истории ввода — под Ctrl"
        );
        assert_eq!(ui.keys.page, ScrollAction::Chat);
        assert_eq!(ui.keys.up, ScrollAction::History);
        assert_eq!(ui.keys.down, ScrollAction::History);
    }

    #[test]
    fn test_scroll_key_actions() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str(
            r#"
        [ui]
        [ui.keys]
        wheel = "buffer"
        ctrl_wheel = "none"
        page = "chat"
        up = "caret"
        down = "caret"
        "#,
        )
        .expect("keys config");
        assert_eq!(w.ui.keys.wheel, ScrollAction::Buffer);
        assert_eq!(w.ui.keys.ctrl_wheel, ScrollAction::None);
        assert_eq!(w.ui.keys.page, ScrollAction::Chat);
        assert_eq!(w.ui.keys.up, ScrollAction::Caret);
        assert_eq!(w.ui.keys.down, ScrollAction::Caret);
    }

    /// Выдуманное действие обязано быть ошибкой, а не молчаливым дефолтом:
    /// `wheel = "hist"` иначе означало бы «лента» вместо задуманного, и человек
    /// узнавал бы об этом, только намучившись с поведением.
    #[test]
    fn test_unknown_scroll_action_is_rejected() {
        #[derive(Deserialize)]
        // Поле нужно, чтобы десериализация вообще добралась до разбора
        // значения: без `ui` ключ `wheel` в `[ui.keys]` был бы не виден.
        // Проверяется здесь не поле, а сам факт отказа.
        #[allow(dead_code)]
        struct W {
            ui: UiConfig,
        }
        let w: Result<W, toml::de::Error> = toml::from_str("[ui.keys]\nwheel = \"hist\"\n");
        assert!(w.is_err(), "неизвестное действие отвергнуто не было");
    }

    #[test]
    fn test_spelling_config() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str(
            r#"
        [ui]
        [ui.spelling]
        enabled = true
        lang = "ru_RU"
        custom_dict = false
        check_commands = true
        "#,
        )
        .expect("spelling config");
        assert!(w.ui.spelling.enabled);
        assert_eq!(w.ui.spelling.lang, "ru_RU");
        assert!(!w.ui.spelling.custom_dict);
        assert!(w.ui.spelling.check_commands);
    }

    #[test]
    fn test_spelling_config_defaults() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str("[ui]").expect("empty ui");
        assert!(!w.ui.spelling.enabled);
        assert_eq!(w.ui.spelling.lang, "en_US");
        assert!(w.ui.spelling.custom_dict);
        assert!(!w.ui.spelling.check_commands);
    }

    /// Тост по умолчанию включён, а комнаты тостят только по обращению:
    /// молчать с коробки — значит потерять письма, а кричать на каждую реплику
    /// комнаты было поведением до появления этого ключа.
    #[test]
    fn test_notifications_default_to_enabled_and_mentions_only() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str("[ui]").expect("empty ui");
        assert!(w.ui.notifications.enabled, "тосты включены по умолчанию");
        assert_eq!(
            w.ui.notifications.muc,
            MucNotify::Mentions,
            "комнаты по умолчанию тостят только обращения"
        );
    }

    #[test]
    fn test_notifications_section_is_read() {
        #[derive(Deserialize)]
        struct W {
            ui: UiConfig,
        }
        let w: W = toml::from_str(
            r#"
        [ui]
        [ui.notifications]
        enabled = false
        muc = "all"
        "#,
        )
        .expect("notifications config");
        assert!(!w.ui.notifications.enabled);
        assert_eq!(w.ui.notifications.muc, MucNotify::All);
    }

    #[test]
    fn test_an_unknown_notification_mode_is_rejected() {
        // Значение из перечисления, и опечатка обязана быть слышна на старте,
        // а не тихо означать один из режимов.
        let err = toml::from_str::<Config>(
            r#"
        [[account]]
        jid = "u@example.org"
        password_command = ["true"]

        [ui.notifications]
        muc = "whisper"
        "#,
        )
        .expect_err("неизвестный режим тостов обязан быть отвергнут");
        assert!(
            err.to_string().contains("muc"),
            "ошибка обязана называть виноватый ключ: {err}"
        );
    }

    #[test]
    fn test_network_defaults() {
        let net = NetworkConfig::default();
        assert!(net.server.is_none());
        assert!(net.port.is_none());
        assert!(matches!(net.tls, TlsPolicy::Required));
    }

    #[test]
    fn test_auth_section_is_rejected() {
        // Порядок SASL-механизмов выбирает tokio-xmpp — ключ в схеме был ручкой,
        // которая ничего не двигала. Теперь её наличие ломает старт, а не
        // обещает настройку.
        let err = toml::from_str::<Config>(
            r#"
        [[account]]
        jid = "u@h"
        password_command = ["cmd"]

        [account.auth]
        sasl_mechanisms = ["plain"]
        "#,
        )
        .expect_err("auth section must not parse");
        assert!(err.to_string().contains("auth"), "{err}");
    }

    #[test]
    fn test_sm_section_is_rejected() {
        // SM включает библиотека; `enabled`/`max_resume_time` ни на что не
        // влияли, а max_time — атрибут ответа сервера.
        let err = toml::from_str::<Config>(
            r#"
        [[account]]
        jid = "u@h"
        password_command = ["cmd"]

        [account.sm]
        enabled = false
        max_resume_time = 600
        "#,
        )
        .expect_err("sm section must not parse");
        assert!(err.to_string().contains("sm"), "{err}");
    }

    #[test]
    fn test_tls_policy_deser_required() {
        // TOML требует структуру, не голое значение; тестируем в контексте поля
        #[derive(Deserialize)]
        struct Wrapper {
            tls: TlsPolicy,
        }
        let w: Wrapper = toml::from_str("tls = \"required\"").expect("required");
        assert!(matches!(w.tls, TlsPolicy::Required));
    }

    #[test]
    fn test_tls_policy_deser_opportunistic() {
        #[derive(Deserialize)]
        struct Wrapper {
            tls: TlsPolicy,
        }
        let w: Wrapper = toml::from_str("tls = \"opportunistic\"").expect("opportunistic");
        assert!(matches!(w.tls, TlsPolicy::Opportunistic));
    }

    #[test]
    fn test_tls_policy_deser_disabled() {
        #[derive(Deserialize)]
        struct Wrapper {
            tls: TlsPolicy,
        }
        let w: Wrapper = toml::from_str("tls = \"disabled\"").expect("disabled");
        assert!(matches!(w.tls, TlsPolicy::Disabled));
    }

    // -----------------------------------------------------------------------
    // openpgp.encrypt (XEP-0373, Ш3)
    // -----------------------------------------------------------------------

    #[test]
    fn test_ox_encrypt_deser_off_auto_always() {
        // TOML требует структуру, не голое значение; тестируем в контексте поля.
        #[derive(Deserialize)]
        struct Wrapper {
            openpgp: OxConfig,
        }
        for (lit, want) in [
            ("off", OxEncryptMode::Off),
            ("auto", OxEncryptMode::Auto),
            ("always", OxEncryptMode::Always),
        ] {
            let w: Wrapper = toml::from_str(&format!("openpgp = {{ encrypt = \"{lit}\" }}"))
                .unwrap_or_else(|e| panic!("encrypt = \"{lit}\" обязана разбираться: {e}"));
            assert_eq!(w.openpgp.encrypt, want);
        }
    }

    #[test]
    fn test_ox_encrypt_absent_means_off() {
        #[derive(Deserialize)]
        struct Wrapper {
            openpgp: OxConfig,
        }
        let w: Wrapper = toml::from_str("openpgp = { enabled = true }").expect("пустой openpgp");
        assert_eq!(
            w.openpgp.encrypt,
            OxEncryptMode::Off,
            "обновление клиента не вправе включать шифрование само"
        );
    }

    #[test]
    fn test_ox_encrypt_rejects_garbage() {
        #[derive(Deserialize)]
        struct Wrapper {
            openpgp: OxConfig,
        }
        // Ok-ветка читает поле не зря: без неё компилятор зовёт мёртвым
        // единственное поле, а паника с значением честнее голого assert.
        match toml::from_str::<Wrapper>("openpgp = { encrypt = \"давай\" }") {
            Err(_) => {}
            Ok(w) => panic!("выдуманное значение encrypt принято как {:?}", w.openpgp.encrypt),
        }
    }

    // -----------------------------------------------------------------------
    // Config path resolution
    // -----------------------------------------------------------------------

    #[test]
    fn test_config_path_xdg_set() {
        let tmp = tempfile::tempdir().unwrap();
        let p = config_path_inner(Some(tmp.path())).expect("path with override");
        assert_eq!(p, tmp.path().join("xmpp-tui/config.toml"));
    }

    #[test]
    fn test_config_path_no_xdg_falls_to_home() {
        let _env = crate::EnvGuard::lock();
        // Без XDG_CONFIG_HOME читает HOME. Используем temp dir как HOME,
        // чтобы не полагаться на глобальное состояние.
        let home_dir = tempfile::tempdir().unwrap();
        let home = home_dir.path().to_str().unwrap().to_string();

        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();

        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::set_var("HOME", &home);
        let p = config_path().expect("path with HOME");

        if let Some(v) = saved_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }

        assert_eq!(
            p,
            std::path::PathBuf::from(format!("{home}/.config/xmpp-tui/config.toml"))
        );
    }

    #[test]
    fn test_config_path_no_home() {
        let _env = crate::EnvGuard::lock();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();

        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::remove_var("HOME");
        let r = config_path();

        if let Some(v) = saved_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }

        assert!(r.is_err());
        assert!(
            r.unwrap_err().to_string().contains("HOME"),
            "error should mention $HOME"
        );
    }

    // -----------------------------------------------------------------------
    // Load from file (integration-light)
    // -----------------------------------------------------------------------

    #[test]
    fn test_load_nonexistent() {
        let _env = crate::EnvGuard::lock();
        // Создаём пустую директорию без config.toml,
        // чтобы не зависеть от глобального XDG_CONFIG_HOME
        let tmp = tempfile::tempdir().unwrap();
        let saved = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", tmp.path().to_str().unwrap());

        let result = Config::load();

        if let Some(v) = saved {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }

        assert!(
            result.is_ok(),
            "Config::load should return Ok(None) when no config exists"
        );
        assert!(
            result.unwrap().is_none(),
            "should be None when no config file"
        );
    }

    /// Пустая `XDG_CONFIG_HOME` для XDG Base Directory — то же самое, что
    /// отсутствующая («if not set or empty»). `PathBuf::from("")` давал
    /// `xmpp-tui/config.toml`: конфиг искался в текущей директории запуска, а
    /// настоящий в `~/.config` объявлялся отсутствующим.
    #[test]
    fn test_config_path_ignores_an_empty_xdg_config_home() {
        let _env = crate::EnvGuard::lock();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        let path = config_path_inner(None).expect("путь обязан строиться из HOME");
        assert_eq!(
            path,
            PathBuf::from("/home/tester/.config/xmpp-tui/config.toml"),
            "пустой XDG_CONFIG_HOME не обязан делать путь относительным"
        );

        if let Some(v) = saved_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    // --- Документированный «полный пример» конфига (§8 OPTIONS.md) ---
    //
    // README называет §8 источником всех ключей, значит пример обязан быть
    // полным и разбираемым. Второй список ключей в тесте держать нельзя — он
    // распоролся бы о схему в новом месте, поэтому имена полей вынимаются из
    // самого десериализатора: при `deny_unknown_fields` serde на неизвестном
    // ключе пишет «unknown field `x`, expected one of `a`, `b`» (или
    // «expected `a` or `b`», когда поля два), а на листе — «invalid type».

    /// Имена секций/полей из сообщения serde об unknown field; `None` — ошибка
    /// другая, то есть путь лист, а не таблица.
    fn fields_from_error(msg: &str) -> Option<Vec<String>> {
        let tail = msg.split_once("unknown field")?.1;
        let quoted: Vec<String> = tail
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect();
        // Первое имя — сама проба, оно схеме неизвестна по определению.
        Some(quoted.into_iter().skip(1).collect())
    }

    /// Поля таблицы по документу пробы (`None` — это лист).
    fn fields_of(doc: &str) -> Option<Vec<String>> {
        match toml::from_str::<Config>(&format!("{doc}xtui_probe = 1")) {
            Err(e) => fields_from_error(&e.to_string()),
            Ok(_) => panic!(
                "схема приняла неизвестный ключ после `{}` — секция без `deny_unknown_fields`",
                doc.replace('\n', " ")
            ),
        }
    }

    /// Все листья схемы в dotted-нотации (`ui.mouse.scroll_lines`,
    /// `account.mam.enabled`). Массивы таблиц (`account`) TOML требует
    /// объявлять `[[...]]`, и вложенная секция обязана идти за элементом.
    fn schema_leaves(prefix: &str, prologue: &str, fields: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for f in fields {
            let path = if prefix.is_empty() {
                f.clone()
            } else {
                format!("{prefix}.{f}")
            };
            let table = format!("{prologue}[{path}]\n");
            let array = format!("{prologue}[[{path}]]\n");
            if let Some(inner) = fields_of(&table) {
                out.extend(schema_leaves(&path, &table, &inner));
            } else if let Some(inner) = fields_of(&array) {
                out.extend(schema_leaves(&path, &array, &inner));
            } else {
                out.push(path);
            }
        }
        out
    }

    /// Dotted-ключи разобранного TOML (`[[account]]` даёт `account.<ключ>`).
    fn dotted_keys(value: &toml::Value, prefix: &str, out: &mut Vec<String>) {
        match value {
            toml::Value::Table(t) => {
                for (k, v) in t {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    match v {
                        toml::Value::Table(_) | toml::Value::Array(_) => dotted_keys(v, &path, out),
                        _ => out.push(path),
                    }
                }
            }
            toml::Value::Array(items) => {
                // Пустой массив — всё равно документированный ключ: `url_open_cmd = []`.
                if items.is_empty() {
                    out.push(prefix.to_string());
                }
                for item in items {
                    dotted_keys(item, prefix, out);
                }
            }
            _ => out.push(prefix.to_string()),
        }
    }

    /// Первый ```toml-блок после `after`.
    fn toml_block(doc: &str, after: &str) -> Option<String> {
        let rest = &doc[doc.find(after)?..];
        let open = rest.find("```toml")? + "```toml".len();
        let body = &rest[open..];
        Some(body[..body.find("```")?].to_string())
    }

    /// «Полный валидный пример» обязан быть полным: ключ, которого нет в
    /// примере, человек в конфиге просто не найдёт.
    #[test]
    fn test_the_documented_example_config_is_complete() {
        let doc = std::fs::read_to_string("docs/design/OPTIONS.md")
            .expect("OPTIONS.md читается из корня пакета");
        let block = toml_block(&doc, "## 8.").expect("в §8 есть ```toml-блок с примером");
        let _: Config =
            toml::from_str(&block).expect("пример из §8 обязан разбираться реальной схемой");

        let value: toml::Value = toml::from_str(&block).expect("пример — валидный TOML");
        let mut example = Vec::new();
        dotted_keys(&value, "", &mut example);
        example.sort();
        example.dedup();

        let root = fields_of("").expect("корневая таблица обязана перечислить поля схемы");
        let mut schema = schema_leaves("", "", &root);
        schema.sort();
        schema.dedup();

        let missing: Vec<&String> = schema.iter().filter(|k| !example.contains(k)).collect();
        let extra: Vec<&String> = example.iter().filter(|k| !schema.contains(k)).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "пример в §8 разошёлся со схемой (`Config`): нет {missing:?}, лишнего {extra:?}",
        );

        // README обязан называть то число ключей, которое действительно в схеме.
        let readme = std::fs::read_to_string("README.md").expect("README читается из корня пакета");
        let claimed: Option<usize> = readme.find("со всеми ").and_then(|i| {
            readme[i + "со всеми ".len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        });
        assert_eq!(
            claimed,
            Some(schema.len()),
            "README обещает другое число ключей, чем в схеме (`{}` шт.)",
            schema.len()
        );
    }

    /// `xmpp-tui.example.toml` человек получает дословно: `/config example`
    /// печатает этот файл в журнал, а `main.rs` выдаёт его же на `config-example`.
    /// Значит он обязан разбираться реальной схемой, а не только быть валидным
    /// TOML: `UiConfig` с `deny_unknown_fields` отвергает выдуманную секцию
    /// целиком, и молчавшая проверка делала из «примера» конфиг, который клиент
    /// не принимает.
    #[test]
    fn test_the_shipped_example_config_is_parseable() {
        let example = std::fs::read_to_string("xmpp-tui.example.toml")
            .expect("пример читается из корня пакета");
        let cfg: Config = toml::from_str(&example)
            .expect("xmpp-tui.example.toml обязан разбираться реальной схемой `Config`");
        assert!(!cfg.account.is_empty(), "пример обязан описывать учётную запись");

        // Разбирается — ещё не значит «в схеме»: структура без
        // `deny_unknown_fields` молча проглотит ключ-призрак.
        let value: toml::Value = toml::from_str(&example).expect("пример — валидный TOML");
        let mut keys = Vec::new();
        dotted_keys(&value, "", &mut keys);
        keys.sort();
        keys.dedup();
        let root = fields_of("").expect("корневая таблица обязана перечислить поля схемы");
        let mut schema = schema_leaves("", "", &root);
        schema.sort();
        schema.dedup();
        let extra: Vec<&String> = keys.iter().filter(|k| !schema.contains(k)).collect();
        assert!(
            extra.is_empty(),
            "в xmpp-tui.example.toml есть ключи вне схемы `Config`: {extra:?}"
        );
    }

    /// `/ibb` работает из коробки уже сегодня, поэтому и ключ обязан значить
    /// «включено»: выключенный дефолт при работающей команде врёт и примеру
    /// конфига, и `/help ibb`, и самому себе при чтении `[account.upload]`.
    #[test]
    fn test_ibb_defaults_are_the_way_the_command_already_behaves() {
        let cfg = UploadConfig::default();
        assert!(
            cfg.ibb_enabled,
            "IBB выключен дефолтом, хотя /ibb работает без всякого конфига"
        );
        assert_eq!(cfg.ibb_block_size, 4096, "размер блока по умолчанию");
        assert_eq!(cfg.ibb_max_size, 10 * 1024 * 1024, "лимит по умолчанию");
    }

    /// Кап `/upload` обязан иметь дефолт: отказ «до чтения» без числа, с которым
    /// сравнивать, превращается в молчаливое чтение чего принесли.
    #[test]
    fn test_кап_загрузки_по_умолчанию_пятьдесят_мебибайт() {
        assert_eq!(
            UploadConfig::default().max_size,
            50 * 1024 * 1024,
            "дефолтный кап `/upload` разошёлся с 50 МиБ"
        );
    }
}
