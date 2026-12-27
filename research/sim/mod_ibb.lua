-- mod_ibb — минимальный маршрутизатор XEP-0047 для стенда.
--
-- В ядре Prosody модуля IBB никогда не было, а из prosody-modules его убрали:
-- манифесты trunk (plugins/), 0.12 и prosody-modules@tip не содержат ни одной
-- строки «ibb» (проверено 2026-12-27). Без обработчика ns
-- `http://jabber.org/protocol/ibb` станцию никто не берёт, и Prosody сам
-- выдаёт cancel/service-unavailable через stanza_router.handle_unhandled_stanza
-- — клиент видит это как «отказ собеседника», которого собеседник не видел
-- (Ш28).
--
-- Здесь СОЗНАТЕЛЬНО тоньше оригинала: <open/> не заверяется состоянием
-- сервера, sid не запоминается, acc/recg/таймауты нет. Стенд проверяет
-- клиента, а не пересборку сервера: пир (research/sim/peer.py) сам решает,
-- принимать ли чужой sid.
--
-- Диспетчер ns в Prosody 13 — mod_iq (он в autoload_modules,
-- core/modulemanager.lua:31, т.е. грузится всегда): событие `iq/bare` он
-- раскручивает в `iq/bare/<ns>:<тело>`, куда и пишется module:hook от ns.
-- Для `iq/full` раскрутки нет, но она и не нужна: full-сессию роутер находит
-- сам и доставляет без ведома ns-обработчиков. Второй заходом
-- (`iq-set/bare/...`) mod_iq не идёт, когда первый вернул не nil: на
-- успешной доставке возвращаем true, иначе станция утонет во
-- handle_unhandled_stanza — ровно с тем 503, с которого Ш28 начался.
--
-- Ниже регистрируется и ns-паттерн (как положено), и СЫРОЙ `iq/bare`/`iq/self`
-- с собственной проверкой xmlns. Паттерн работает (27.12: `MODIBB PATTERN
-- open` в логе стенда), но на разных перезапусках станция попадала то в
-- паттерн, то в сырой хук — при равном приоритете порядок обработчиков одного
-- события стенду не обещан. Оставлены оба: ветки делают одно и то же, и
-- результат от порядка не зависит.
-- Чужой ns сырой хук возвращает nil — mod_iq докручивает раскрутку сам.
--
-- `iq/self` держим отдельно: на нём stanza_router снимает attr.to
-- (core/stanza_router.lua:180), так что адресата в станции уже нет.

local st = require "prosody.util.stanza";
local jid_bare = require "prosody.util.jid".bare;

local ibb_ns = "http://jabber.org/protocol/ibb";

local full_sessions = prosody.full_sessions;
local bare_sessions = prosody.bare_sessions;

local function deliver(event)
    local origin, stanza = event.origin, event.stanza;
    -- На `iq/self` stanza_router снимает attr.to — доставляем себе же.
    local to = stanza.attr.to or origin.full_jid;
    if not to then
        origin.send(st.error_reply(stanza, "modify", "bad-request",
            "IBB stanzas must have a recipient"));
        return true;
    end
    local sent = false;
    local session = full_sessions[to];
    if session then sent = session.send(stanza) end
    if not sent then
        local user = bare_sessions[jid_bare(to)];
        if user then
            -- mod_message (:45) берёт user.top_resources, но считает его
            -- util/presence.lua:29, т.е. после ПЕРВОЙ presence. Зонд-пир
            -- presence не шлёт — на голом top_resources доставка молча
            -- превращалась в 503. Берём ресурсы: top_resources если есть,
            -- иначе все сессии пользователя.
            local top = user.top_resources;
            if top then
                for i = 1, #top do sent = top[i].send(stanza) or sent end
            else
                for _, s in pairs(user.sessions) do
                    sent = s.send(stanza) or sent;
                end
            end
        end
    end
    if not sent
       and (stanza.attr.type == "set" or stanza.attr.type == "get") then
        -- Адресат недоступен — честный 503 отправителю (молчание стоило бы
        -- клиенту таймаут вместо отказа).
        origin.send(st.error_reply(stanza, "cancel", "service-unavailable"));
    end
    return true;
end

for _, body in ipairs({ "open", "data", "close" }) do
    module:hook("iq/bare/" .. ibb_ns .. ":" .. body, deliver);
end

local ibb_bodies = { open = true, data = true, close = true };

local function is_ibb(event)
    local stanza = event.stanza;
    local t = stanza.attr.type;
    if t ~= "set" and t ~= "get" then return false end
    local child = stanza.tags[1];
    return child ~= nil and child.attr.xmlns == ibb_ns
        and ibb_bodies[child.name] == true;
end

for _, ev in ipairs({ "iq/bare", "iq/self" }) do
    module:hook(ev, function(event)
        if is_ibb(event) then return deliver(event) end
    end);
end
