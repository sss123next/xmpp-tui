-- mod_s5b_relay — доставка S5B-офферов (XEP-0065) юзеру по bare-JID.
--
-- Оффер — <iq type='set' to='user@host'><query xmlns=bytestreams .../>, т.е.
-- IQ SET в ns bytestreams на BARE-адрес собеседника. В Prosody такой станции
-- взяться некуда: mod_proxy65 — компонент, он слушает свой сервис-джид
-- (proxy.localhost) и до чужих bare-доставок дела не имеет; диспетчер mod_iq
-- раскручивает `iq/bare` в `iq/bare/<ns>:<тело>`, обработчиков ns bytestreams
-- нет ни в ядре, ни в prosody-modules — станция тонет в
-- stanza_router.handle_unhandled_stanza, и отправитель получает
-- cancel/service-unavailable, которого адресат никогда не видел (тот же
-- механизм, что дал 503 для IBB в Ш28; см. mod_ibb.lua).
--
-- Это стендовая подпорка, а не «настоящий XMPP»: сервер обязан доставить IQ
-- на bare всем ресурсам (или честно отказать), и реализуют это те серверы,
-- где для ns есть обработчик/модуль. Клиент наш НЕ правится под стенд: он
-- пишет bare, как его научил пользователь; решают стендовый конфиг и воля
-- адресата. Полный JID в /ft s5b --jid работает без этого модуля — full-сес-
-- сию роутер находит сам.
--
-- Доставка — копия semantics mod_ibb: полный JID сессии, иначе top_resources
-- (после первой presence) либо все сессии юзера; ни одной — честный 503 и
-- return true (молчание стоило бы клиенту таймаута вместо отказа).
-- Двойная регистрация (ns-паттерн + сырой iq/bare с проверкой xmlns) — по
-- тем же причинам, что в mod_ibb: порядок обработчиков одного события при
-- равном приоритете стенду не обещан, а ветки идентичны.

local st = require "prosody.util.stanza";
local jid_bare = require "prosody.util.jid".bare;

local bs_ns = "http://jabber.org/protocol/bytestreams";

local full_sessions = prosody.full_sessions;
local bare_sessions = prosody.bare_sessions;

local function deliver(event)
    local origin, stanza = event.origin, event.stanza;
    local to = stanza.attr.to or origin.full_jid;
    if not to then
        origin.send(st.error_reply(stanza, "modify", "bad-request",
            "bytestreams stanzas must have a recipient"));
        return true;
    end
    local sent = false;
    local session = full_sessions[to];
    if session then sent = session.send(stanza) end
    if not sent then
        local user = bare_sessions[jid_bare(to)];
        if user then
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
        origin.send(st.error_reply(stanza, "cancel", "service-unavailable"));
    end
    return true;
end

module:hook("iq/bare/" .. bs_ns .. ":query", deliver);

local function is_bs(event)
    local stanza = event.stanza;
    local t = stanza.attr.type;
    if t ~= "set" and t ~= "get" then return false end
    local child = stanza.tags[1];
    return child ~= nil and child.attr.xmlns == bs_ns
        and child.name == "query";
end

for _, ev in ipairs({ "iq/bare", "iq/self" }) do
    module:hook(ev, function(event)
        if is_bs(event) then return deliver(event) end
    end);
end
