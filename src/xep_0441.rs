//! Message Archive Management Preferences (XEP-0441): что сервер вообще
//! соизволил архивировать.
//!
//! MAM (XEP-0313) умеет только выгружать то, что лежит в архиве, и молчит,
//! когда не лежит: пустая выкладка неотличима от «выгрузка не удалась». Эта
//! спецификация добавляет `<prefs/>` — запрос политики, по которой сервер
//! решил, что данный разговор не пишется. Знать её клиенту нужно не для
//! настройки (мы ничего не меняем), а чтобы честно сказать пользователю
//! «архив пуст, потому что `default='never'`», а не молча показать пустую ленту.
//!
//! Разбираем и применяем мы только то, что прислал сервер; `set` здесь не
//! строим — менять чужую политику архивации клиент без прямой просьбы не
//! имеет права.

use minidom::Element;

/// Пространство имён MAM: `<prefs/>` живёт в нём же, что и `<query/>`.
const MAM_NS: &str = "urn:xmpp:mam:2";

/// Политика по умолчанию (`default` у `<prefs/>`, XEP-0441 §2.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveDefault {
    /// Пишется всё подряд.
    Always,
    /// Не пишется ничего.
    Never,
    /// Пишется, только если голый JID собеседника есть в ростере.
    Roster,
}

/// Текущие предпочтения архивации: политика плюс два списка исключений.
///
/// `Default` не выводим сознательно: политика «по умолчанию для неизвестного
/// сервера» была бы вымыслом, а молчание о политике клиент переживает нормально.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MamPrefs {
    /// Что делать с JID'ом, который не попал ни в один список.
    pub default: ArchiveDefault,
    /// Архивировать независимо от политики (XEP-0441 §2.1).
    pub always: Vec<String>,
    /// Не архивировать независимо от политики.
    pub never: Vec<String>,
}

/// Чем обосновано решение. Пользователю нужен именно ответ «почему», а не
/// только вердикт: «не архивируется» без причины оставляет его наедине с
/// пустой лентой и подозрением, что клиент что-то потерял.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveDecision {
    /// Станции этого адресата лягут в архив.
    Archived,
    /// Адресат попал в список `<never/>`.
    ListedNever,
    /// Ни в одном списке, но политика `default='never'`.
    DefaultNever,
    /// Политика `default='roster'`, а собеседника в ростере нет.
    NotInRoster,
}

impl ArchiveDecision {
    pub fn is_archived(self) -> bool {
        self == Self::Archived
    }
}

impl MamPrefs {
    /// Архивируется ли переписка с `target`.
    ///
    /// `in_roster` вызывается только при `default='roster'` — у клиента нет
    /// смысла держать копию ростера ради политик, где он не нужен.
    pub fn archives(&self, target: &str, in_roster: impl FnMut(&str) -> bool) -> bool {
        self.decision(target, in_roster).is_archived()
    }

    /// То же решение и его причина.
    pub fn decision(
        &self,
        target: &str,
        mut in_roster: impl FnMut(&str) -> bool,
    ) -> ArchiveDecision {
        // Списки важнее политики — иначе `never` означает ровно ничего. Что
        // делать, когда JID угодил в оба, XEP-0441 не оговаривает: читаем
        // консервативно, раз просили не хранить — не храним.
        if self.never.iter().any(|l| listed_matches(l, target)) {
            return ArchiveDecision::ListedNever;
        }
        if self.always.iter().any(|l| listed_matches(l, target)) {
            return ArchiveDecision::Archived;
        }
        match self.default {
            ArchiveDefault::Always => ArchiveDecision::Archived,
            ArchiveDefault::Never => ArchiveDecision::DefaultNever,
            ArchiveDefault::Roster => {
                if in_roster(bare_of(target)) {
                    ArchiveDecision::Archived
                } else {
                    ArchiveDecision::NotInRoster
                }
            }
        }
    }
}

/// Запрос текущих предпочтений (XEP-0441 §2.1, пример 1).
pub fn prefs_get_xml(id: &str) -> String {
    format!(
        "<iq xmlns='jabber:client' type='get' id='{id}'><prefs xmlns='{MAM_NS}'/></iq>"
    )
}

/// Разобрать `<prefs/>` из нагрузки `<iq type='result'/>` (аргумент — сама
/// нагрузка, как её отдаёт `xmpp_parsers`, см. `mam_fin_page`). `None` — если
/// это не `<prefs/>` нашего пространства имён либо если политика не читается.
pub fn parse_prefs(payload: &Element) -> Option<MamPrefs> {
    if !payload.is("prefs", MAM_NS) {
        return None;
    }
    let default = match payload.attr("default").map(str::trim) {
        Some("always") => ArchiveDefault::Always,
        Some("never") => ArchiveDefault::Never,
        Some("roster") => ArchiveDefault::Roster,
        // Спецификация обязывает атрибут быть одним из трёх значений; если
        // сервер придумал четвёртое, мы не знаем, архивируется ли что-нибудь,
        // и выдумывать ответ пользователю незачем.
        other => {
            tracing::warn!("MAM prefs: политика {other:?} неизвестна, предпочтения отброшены");
            return None;
        }
    };
    Some(MamPrefs {
        default,
        always: listed_jids(payload, "always"),
        never: listed_jids(payload, "never"),
    })
}

/// JID'ы из `<always/>`/`<never/>` (XEP-0441 §2.1: элементы MUST присутствовать,
/// даже пустые, а JID'ы обёрнуты в `<jid/>`). Отсутствующий список читаем как
/// пустой: политика-то известна, и из-за кривого сервера лишать пользователя
/// ответа — только вредить.
fn listed_jids(payload: &Element, list: &str) -> Vec<String> {
    payload
        .children()
        .filter(|c| c.is(list, MAM_NS))
        .flat_map(|c| c.children())
        .filter(|j| j.is("jid", MAM_NS))
        .map(|j| j.text().trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

/// Голый JID: всё до `/`. Ресурс — наша локальная деталь, сервер при
/// сопоставлении её отбрасывает.
fn bare_of(jid: &str) -> &str {
    jid.split('/').next().unwrap_or(jid)
}

/// Сверка цели с записью списка (XEP-0441 §2.3.1): запись с ресурсом
/// сравнивается «как есть», запись без ресурса — с целью тоже без ресурса.
fn listed_matches(listed: &str, target: &str) -> bool {
    if listed.contains('/') {
        listed == target
    } else {
        bare_of(listed) == bare_of(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `<prefs/>` с указанными атрибутами и детьми.
    fn prefs_el(attrs: &str, children: &str) -> Element {
        format!("<prefs xmlns='{MAM_NS}'{attrs}>{children}</prefs>")
            .parse()
            .expect("тестовые prefs обязаны разбираться")
    }

    fn parsed(default: &str, lists: &str) -> Option<MamPrefs> {
        parse_prefs(&prefs_el(&format!(" default='{default}'"), lists))
    }

    #[test]
    fn t_prefs_get_asks_for_the_current_policy() {
        let iq: Element = prefs_get_xml("mam-prefs-7")
            .parse()
            .expect("запрос обязан разбираться");
        assert!(iq.is("iq", "jabber:client"));
        assert_eq!(iq.attr("type"), Some("get"));
        assert_eq!(iq.attr("id"), Some("mam-prefs-7"));
        let el = iq
            .children()
            .find(|c| c.is("prefs", MAM_NS))
            .expect("запрос prefs обязан быть в пространстве MAM");
        assert_eq!(el.attr("default"), None, "get не навязывает политику");
        assert_eq!(el.children().count(), 0, "get спрашивает, а не приказывает");
    }

    #[test]
    fn t_the_default_policy_is_parsed() {
        for (attr, expected) in [
            ("always", ArchiveDefault::Always),
            ("never", ArchiveDefault::Never),
            ("roster", ArchiveDefault::Roster),
        ] {
            let p = parsed(attr, "<always/><never/>")
                .unwrap_or_else(|| panic!("политика {attr} обязана разбираться"));
            assert_eq!(p.default, expected, "default='{attr}'");
        }
    }

    /// Без политики разбирать нечего, а угадывать — значит заверить
    /// пользователя, что архив есть (или что его нет) на пустом месте.
    #[test]
    fn t_a_policy_we_do_not_understand_is_not_parsed() {
        assert_eq!(parse_prefs(&prefs_el("", "")), None, "нет атрибута default");
        assert_eq!(parse_prefs(&prefs_el(" default=''", "")), None, "пустой default");
        assert_eq!(parsed("sometimes", "<always/><never/>"), None, "неизвестная политика");
        assert_eq!(parsed("ALWAYS", "<always/><never/>"), None, "регистр значим");
    }

    /// XEP-0441 §2.1: `<always/>` и `<never/>` MUST присутствовать, даже пустые.
    /// Сервер, который их не прислал, нарушает спеку — но default-то известен,
    /// и ради педантизма лишать пользователя ответа нельзя.
    #[test]
    fn t_empty_lists_are_the_norm_and_absent_ones_are_tolerated() {
        let p = parse_prefs(&prefs_el(" default='roster'", "<always/><never/>"))
            .expect("политика есть");
        assert!(p.always.is_empty() && p.never.is_empty(), "пустые списки — норма");

        let bare = parse_prefs(&prefs_el(" default='never'", "")).expect("списков нет, default читается");
        assert_eq!(bare.default, ArchiveDefault::Never);
        assert!(bare.always.is_empty() && bare.never.is_empty());
    }

    #[test]
    fn t_jids_are_read_from_both_lists() {
        let p = parsed(
            "always",
            "<always><jid>romeo@montague.lit</jid><jid>nurse@montague.lit/troll</jid></always>\
             <never><jid>tybalt@capulet.lit</jid></never>",
        )
        .expect("списки обязаны разбираться");
        assert_eq!(
            p.always,
            vec!["romeo@montague.lit", "nurse@montague.lit/troll"],
            "порядок за сервером и менять его незачем"
        );
        assert_eq!(p.never, vec!["tybalt@capulet.lit"]);
    }

    /// XEP-0441 §2.3.1: голый JID в списке сверяется с целью без ресурса.
    #[test]
    fn t_a_bare_listed_jid_matches_a_resourced_target() {
        let p = parsed("always", "<always/><never><jid>tybalt@capulet.lit</jid></never>")
            .expect("политика есть");
        assert!(
            !p.archives("tybalt@capulet.lit/viator", |_| false),
            "список без ресурса накрывает любой ресурс цели"
        );
    }

    /// ...а JID с ресурсом, наоборот, сравнивается «как есть»: строчка
    /// `tybalt@capulet.lit/viator` не имеет права отменять архив для
    /// `tybalt@capulet.lit/desktop`.
    #[test]
    fn t_a_resourced_listed_jid_binds_to_that_resource_only() {
        let p = parsed(
            "always",
            "<always/><never><jid>tybalt@capulet.lit/viator</jid></never>",
        )
        .expect("политика есть");
        assert!(
            !p.archives("tybalt@capulet.lit/viator", |_| false),
            "точное совпадение с ресурсом работает"
        );
        assert!(
            p.archives("tybalt@capulet.lit/desktop", |_| false),
            "другой ресурс того же бара — не та запись списка"
        );
    }

    /// `default='roster'` — сверка по ростеру, и обязательно голым JID'ом
    /// (XEP-0441 §2.3.1: «the comparison MUST use the bare target JID»).
    #[test]
    fn t_the_roster_default_asks_about_the_bare_jid() {
        let p = parsed("roster", "<always/><never/>").expect("политика есть");
        let mut asked = Vec::new();
        let mut ask = |jid: &str| {
            asked.push(jid.to_string());
            jid == "romeo@montague.lit"
        };
        assert!(
            p.archives("romeo@montague.lit/capulet", &mut ask),
            "в ростере — архивируется"
        );
        assert!(
            !p.archives("tybalt@capulet.lit/capulet", &mut ask),
            "вне ростера — нет"
        );
        assert_eq!(
            asked,
            vec!["romeo@montague.lit", "tybalt@capulet.lit"],
            "ростер спрашивается по голому JID'у"
        );
    }

    /// Порядок при JID'е в обоих списках XEP-0441 не задаёт — выбираем
    /// консервативный.
    #[test]
    fn t_the_never_list_wins_over_the_always_list() {
        let p = parsed(
            "always",
            "<always><jid>mercutio@verona.lit</jid></always>\
             <never><jid>mercutio@verona.lit</jid></never>",
        )
        .expect("политика есть");
        assert!(!p.archives("mercutio@verona.lit", |_| false));
    }

    #[test]
    fn t_a_foreign_prefs_element_is_not_ours() {
        let foreign: Element = "<prefs xmlns='urn:example:mam' default='always'/>"
            .parse()
            .unwrap();
        assert_eq!(
            parse_prefs(&foreign),
            None,
            "локальное имя совпало, пространство имён — нет"
        );
        let other: Element = format!("<marking xmlns='{MAM_NS}' default='always'/>")
            .parse()
            .unwrap();
        assert_eq!(parse_prefs(&other), None, "пространство имён наше, элемент — другой");
    }

    /// Вердикт обязан называть причину: «не архивируется» без объяснения — тот
    /// же пустой экран, только с галочкой.
    #[test]
    fn t_the_decision_names_the_reason() {
        let listed = parsed(
            "always",
            "<never><jid>tybalt@capulet.lit</jid></never>",
        )
        .expect("политика есть");
        assert_eq!(
            listed.decision("tybalt@capulet.lit", |_| true),
            ArchiveDecision::ListedNever,
            "список `<never/>` — отдельная причина, а не default"
        );

        let forbidden = parsed(
            "never",
            "<always><jid>romeo@montague.lit</jid></always>",
        )
        .expect("политика есть");
        assert_eq!(
            forbidden.decision("romeo@montague.lit", |_| false),
            ArchiveDecision::Archived,
            "`<always/>` работает и поверх default='never'"
        );
        assert_eq!(
            forbidden.decision("mercutio@verona.lit", |_| true),
            ArchiveDecision::DefaultNever
        );

        let rosters = parsed("roster", "<always/><never/>").expect("политика есть");
        assert_eq!(
            rosters.decision("romeo@montague.lit", |_| true),
            ArchiveDecision::Archived
        );
        assert_eq!(
            rosters.decision("tybalt@capulet.lit", |_| false),
            ArchiveDecision::NotInRoster,
            "дело не в запрете, а в отсутствии контакта в ростере"
        );
    }

    /// `archives` — удобная проекция того же решения; расхождение двух ответов
    /// означало бы, что кто-то из них вранье.
    #[test]
    fn t_archives_agrees_with_the_decision() {
        let p = parsed(
            "roster",
            "<always><jid>a@ex</jid></always><never><jid>b@ex</jid></never>",
        )
        .expect("политика есть");
        for target in ["a@ex", "b@ex", "c@ex", "d@ex/x"] {
            for in_roster in [true, false] {
                assert_eq!(
                    p.archives(target, |_| in_roster),
                    p.decision(target, |_| in_roster).is_archived(),
                    "расхождение для {target} при in_roster={in_roster}"
                );
            }
        }
    }
}
