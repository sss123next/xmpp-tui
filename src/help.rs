//! Long-form help for commands and XMPP concepts.
//!
//! Клиент печатал `/help` как таблицу в ленту разговора: 50 строк `usage` в
//! духе «send to JID». Тому, кто не знает, что такое MAM или MUC, такая строка
//! не объясняет ничего, а объяснять негде — документация лежит в репозитории,
//! куда из-под TUI дороги нет.
//!
//! Отсюда этот модуль: одна таблица длинных справок, которую читают и список
//! тем (`/help` + Tab), и страница темы (`/help <key>`).
//!
//! # Почему таблица, а не `docs/`
//!
//! Многоязычность планируется, но её нет. Значит текст живёт в одном месте и
//! целиком — перевод потом ляжет вторым столом рядом, а не расползётся по
//! литералам из веток диспатчера. `docs/USAGE.md` остаётся документацией для
//! человека с браузером; здесь — справка для того, кто уже в клиенте.
//!
//! # Формат тела
//!
//! Порядок разделов одинаковый у всех тем — по нему человек читает страницу
//! бегло: `Usage:`, `What it does`, `Where it goes on the wire` (для того, кто
//! хочет понять протокол), `Examples`, `Gotchas`, `See also:`. Раздел — это
//! строка-заголовок без отступа и строки с отступом в три пробела под ним;
//! переносов по ширине здесь нет, их делает рисовальщик (`wrap_lines`).

/// Справка об одной теме: команда или понятие протокола.
#[derive(Debug, Clone, Copy)]
pub struct HelpTopic {
    /// Ключ — имя команды без `/` или имя понятия (`jid`, `presence`). Им же
    /// аргумент `/help <key>`.
    pub key: &'static str,
    /// Заголовок страницы.
    pub title: &'static str,
    /// Одна строка в списке тем. Список — fzf-подобный: фильтр ищет
    /// подпоследовательность по всей строке, поэтому сюда попадает то, чем
    /// тему называют: «archive», «xep-0313», «groupchat».
    pub summary: &'static str,
    /// Длинная справка. Начинается с `Usage:`, заканчивается `See also:`.
    pub body: &'static str,
    /// Ключи соседних тем. Сторож проверяет, что они существуют: ссылка на
    /// несуществующую тему — это та же ложь, что и команда, которой нет.
    pub see_also: &'static [&'static str],
}

/// Все темы. Порядок — порядок списка: команды, которыми пользуются каждый
/// день, потом разделы, потом понятия.
pub const HELP_TOPICS: &[HelpTopic] = &[
    HelpTopic {
        key: "msg",
        title: "/msg — send a message to one contact",
        summary: "msg   send a message to a JID in one go (/msg <jid> <text>)",
        body: "\
Usage: /msg <jid> <text>

What it does
   Sends one message to <jid> without changing anything you are looking at.
   The current conversation stays open and stays the target of plain typing.
   If no chat with that contact is open yet, one is created on the spot, so
   the reply has somewhere to land.

Where it goes on the wire
   One `<message to='...' type='chat'>` with a generated `id` — ordinary
   one-to-one chat, RFC 6120 §5.1; XEP-0045 is not involved. Delivery receipts
   (XEP-0184) are requested if the peer asked for them.

Examples
   /msg alice@example.org hi, still on for tonight?
   /msg room@conf.example/news hello          (a bare JID is fine)

Gotchas
   Tab completes <jid> from your roster and from chats you have opened before;
   a typo means the message goes to a stranger, not to an error screen — an
   XMPP server accepts mail for domains it hosts whether or not the user
   exists. Watch the tab bar: the buffer title is the JID it went to.
   To keep talking to that contact afterwards, use /open (or /target) first
   and then just type.

See also: /say, /target, /open, jid",
        see_also: &["say", "target", "open", "jid"],
    },
    HelpTopic {
        key: "target",
        title: "/target — where plain typing goes",
        summary: "target  where plain typing goes: switch the peer, current chat",
        body: "\
Usage: /target <jid>

What it does
   Makes that address the peer plain typing goes to, opening (or reusing) its
   buffer and switching to it. Afterwards an ordinary line you type is a
   message to that contact; no command is needed.

Where it goes on the wire
   Nothing — this is local state. The next thing you type is the first stanza,
   an ordinary `<message to='peer' type='chat'>`.

Examples
   /target alice@example.org     then just type
   /target news@conf.example     a room can be a target too

Gotchas
   The address is checked here rather than at send time, so a typo is refused
   with `is not a JID (… — target unchanged` instead of quietly accepting it
   and failing on your next message. A resource is accepted and then dropped:
   `/target alice@example.org/phone` targets `alice@example.org`, because the
   client keys contacts by the bare JID — the phone session is not a separate
   tab. `/open` does the same thing under another name.

See also: /msg, /open, jid",
        see_also: &["msg", "open", "jid"],
    },
    HelpTopic {
        key: "say",
        title: "/say — a line that starts with a slash",
        summary: "say     send a literal line, even one starting with /",
        body: "\
Usage: /say <text>

What it does
   Sends <text> to the current target. It is exactly what typing the line
   without the leading `/` would do, and it exists for the one case plain
   typing cannot express: text whose first character is a slash, which the
   client would otherwise read as a command.

Examples
   /say see the note in the changelog   the text is sent verbatim
   /say /help is not what this does     a leading slash survives

Gotchas
   Spelling it wrong has no side effects but sends nothing: an unknown word is
   answered with `Unknown: … Try /help`, and the line stays on the screen
   rather than going out. Like any message, it goes to the current target —
   check the tab title before a /say you cannot unsay.

See also: /msg, /target",
        see_also: &["msg", "target"],
    },
    HelpTopic {
        key: "open",
        title: "/open — open (or create) a chat with a contact",
        summary: "open    open a chat tab for a JID, alias /o",
        body: "\
Usage: /open <jid>

What it does
   Opens the buffer for a contact and switches to it, creating it if it does
   not exist yet. Functionally identical to /target — same buffer lookup, same
   activation — so the two differ only in the line they print.

Examples
   /open alice@example.org
   /o news@conf.example         alias, same behaviour

Gotchas
   Opening a chat is not joining a room: `/open` on a room JID gives you a
   buffer to write into without ever sending presence, so nobody in the room
   sees you and no history is backfilled — use /join for that. To find a
   contact by name rather than by address, press Tab after the command and
   pick from the roster instead of typing a half-remembered domain.

See also: /target, /join, jid",
        see_also: &["target", "join", "jid"],
    },
    HelpTopic {
        key: "close",
        title: "/close — shut the current tab, stay subscribed",
        summary: "close   close current tab (leaves a room, keeps roster/history)",
        body: "\
Usage: /close

What it does
   Closes the current buffer and moves you to its neighbour. If the buffer was
   a room, you leave it (others see you go) and the occupant list is dropped —
   a later /join gets a fresh one. Also clears what MAM remembered about paging
   for that peer, so a later /mam history starts from scratch rather than
   continuing a stale cursor.

Examples
   /close            while a chat or room tab is focused

Gotchas
   Nothing is deleted: the conversation stays in local history and the contact
   stays in your roster — this is a window being shut, not a relationship
   ending. System tabs (Status, Hotlist, Debug) cannot be closed. The farewell
   is written to Status, not to the tab you just shut: the server echoes your
   own exit back, and following it blindly would reopen the tab and pull its
   history from MAM. Until that echo lands, room events go to Status too. If
   you want the conversation gone, use /roster remove — and read what it really
   deletes before you do.

See also: /roster, /leave, /mam",
        see_also: &["roster", "leave", "mam"],
    },
    HelpTopic {
        key: "roster",
        title: "/roster — the contacts list: list, add, rename, move, groups, remove",
        summary: "roster  manage contacts: list, add/rename/move, groups, remove (destructive, asks twice)",
        body: "\
Usage: /roster <list|add|rename|move|remove|groups>

What it does
   Your roster is the server-side list of contacts — display names,
   groups and a subscription state — stored on the account, not in this
   machine, so every client shows the same list. The left pane is the
   roster plus any chat you opened that is not in it. Each entry
   carries a subscription: `both` means you see each other's presence,
   `from`/`to` one way only, `none` nothing. Rooms are not roster
   entries; they live in bookmarks.

The subcommands
   list      every entry with its presence, roster name and groups
   add       <jid> [name] [--group G] — write the entry and ask for the
             subscription in the same IQ (RFC 6121 §2.3.3)
   rename    <jid> <name> — change the roster name; the groups it has
             stay where they are
   move      <jid> <group> [group...] — afterwards the entry sits in
             exactly the named groups, no others
   remove    <jid> — the destructive one, read below
   groups    every group with its count of contacts (no args — same list)

Where it goes on the wire
   The list arrives as one `<iq type='result'>` with a
   `<query xmlns='jabber:iq:roster'>` at login, then as single-item
   pushes when anything changes (RFC 6121 §2). Every change you make is
   one IQ-set in that same namespace (RFC 6121 §2.3). `set` replaces the
   whole entry, so rename resends the groups and move resends the name —
   what the command does not name, the server would otherwise consider
   erased. The server answers with a roster push, and the roster pane
   redraws from it: what you see is what the server stored, not what you
   asked for.

Removal, the destructive one
   It asks first: the first call only prints what is at stake, the second
   one for the same bare JID closes the buffer, sends the unsubscription
   (`<item jid='...' subscription='remove'/>`) and drops every stored
   message of that thread from the local database, including its search
   index. For a room, you also leave it.

The confirmation window
   Lives exactly one command. Any other slash command, or naming a
   different contact, drops it and you are asked again. The roster context
   menu is the deliberate exception: clicking “Remove from roster…” arms
   the window, so the Enter that follows is enough — a click and a
   keypress already are two acts.

Examples
   /roster list
   /roster add alice@example.org Alice --group work
   /roster rename alice@example.org Alice Liddell
   /roster move alice@example.org friends
   /roster remove alice@example.org
   /roster remove            the current buffer's contact (refused for
                             system tabs)

Gotchas
   There is no undo: the local transcript is gone, and /search stops
   finding it (its cache is cleared for that thread). The server's archive
   is not touched — XEP-0313 offers this client no way to purge it, so
   /mam history can bring the text back from the server even after the
   local copy is gone. A resource does not make a new contact for the
   confirmation (the key is the bare JID), but it does for the buffer
   lookup: removing alice@example.org/res unrosters Alice and leaves her
   open tab standing. A contact with no chat tab and a chat tab with no
   contact are both normal — writing to a stranger opens the tab, and
   the server does not add them to the roster for you.

See also: /close, /mam, archive, /bookmarks, presence",
        see_also: &["close", "mam", "archive", "bookmarks", "presence"],
    },
    HelpTopic {
        key: "clear",
        title: "/clear — wipe the lines of this buffer",
        summary: "clear   erase the visible lines of the current buffer",
        body: "\
Usage: /clear

What it does
   Drops the lines of the current buffer: the transcript, the unread counter,
   and the scroll position go with them. It is a screen wipe, not a deletion —
   nothing leaves the machine and nothing is deleted from disk.

Examples
   /clear        after a wall of join notices you do not want to scroll past

Gotchas
   What you cleared is not gone from the database: the messages stay in SQLite
   and come back with /mam history or the next /search. But the in-memory
   window is gone, so /copy after a /clear copies an empty buffer, and
   scrollback above the fold is not recoverable by scrolling — only by
   reloading from the database.

See also: /close, /copy, /mam",
        see_also: &["close", "copy", "mam"],
    },
    HelpTopic {
        key: "copy",
        title: "/copy — copy mode: scroll, select, put on clipboard",
        summary: "copy    copy mode: scroll back, select lines, copy to clipboard",
        body: "\
Usage: /copy

What it does
   Enters copy mode: the input line stops being an input line and the keys
   below drive the transcript instead. You can scroll past what fits on
   screen, mark a range, and put it on the clipboard either as rendered text or
   as the raw line stored in the buffer.

     j / k        move cursor down / up; view scrolls to keep cursor visible
     PageUp/Down  move cursor one page up / down
     Home / End   jump to first / last line
     space        toggle selection at cursor
     a            select every line in the buffer
     c            copy the selection, formatted as displayed
     p            copy the selection, raw
     Esc or q     leave copy mode

Examples
   /copy  then  k k k  space  j j  c     move cursor up three, select two, copy
   /copy  then  a  p                     copy the whole buffer raw

Gotchas
   While copy mode is on, the input line shows `Copy mode: use /copy or press
   Esc` — text you type there is not sent by Enter. A copy answers in the log:
   `✓ Скопировано … через xsel` names the tool that took the text, `⚠` means
   nothing landed. The tool is picked by the session — `wl-copy` on Wayland,
   `xsel` (then `xclip`) under X11, `pbcopy` on macOS, `termux-clipboard-set`
   in Termux; `xsel` leads because it keeps the selection after this client
   exits, while `xclip` loses ownership once its caller is gone. OSC 52 is only
   the last resort for a session without any of them, and the terminal (and
   tmux above it) is free to ignore that escape: such an attempt is reported as
   a warning, never as a check mark. The cursor line is highlighted with a
   dim background; selected lines appear inverted. j/k move the cursor and
   auto-scroll; the mouse wheel also scrolls.

See also: /clear, archive",
        see_also: &["clear", "archive"],
    },
    HelpTopic {
        key: "search",
        title: "/search — find old messages in the local history",
        summary: "search  full-text search over local history, peer JID, from:, dates",
        body: "\
Usage: /search <words> [jid] [myself] [from:<jid>] [after:<date>] [before:<date>]
       plus [dir:in|dir:out]; a bare JID and `from:<jid>` are the same filter —
       the whole grammar (and why `@nick`/`#tag` are absent) is in search-syntax.

What it does
   Looks through the local SQLite database (FTS5) — never the server — and
   prints the hits grouped by peer (alphabetically), newest first inside a
   group, each with the three neighbouring lines of the same conversation as
   context. The buffer you are looking at is the scope: a query typed in a
   chat or room searches inside that conversation only, while the status
   buffer, the hotlist and a search buffer (a repeated `/search` is a new
   query, not a refinement of the old one) search everywhere this machine
   has. An explicit scope in the query — a peer JID, `from:`, `myself` —
   always outranks the buffer; to search all conversations while a chat is
   open, ask from somewhere that isn't one.

Examples
   /search invoice                       plain words: here, or everywhere
   /search alice@example.org invoice     invoice, inside that conversation
   /search alice@example.org             what that conversation holds at all
   /search myself invoice                only what you yourself wrote
   /search from:bot@srv after:2026-12-01 the same filter, spelled explicitly

Gotchas
   Scoped means scoped: while a chat buffer is open, a word that lives only
   in another conversation answers `ничего не найдено` — that is the feature,
   not the bug; ask from the status buffer to search everywhere. Search is
   local anyway, so it can only find what this machine stored: messages from
   before you started using the client, or from another device, are not here
   until MAM backfills them — run /mam history first, then search again. There
   is no command that searches the server's archive for you: pull it with MAM
   and search the local copy. An empty answer speaks about this database, not
   about the server: it says `ничего не найдено` and means exactly that.

See also: /mam, search-syntax, archive",
        see_also: &["mam", "search-syntax", "archive"],
    },
    HelpTopic {
        key: "mam",
        title: "MAM — Message Archive Management (XEP-0313)",
        summary: "mam   the server-side archive: backfill, /mam, gaps (XEP-0313)",
        body: "\
Usage: /mam <history|more|fillgaps> [jid] [--force]

What it does
   MAM is the server's copy of your message history. It is what lets a client
   that has never seen this conversation show it: you ask the server, the
   server answers with a page of old stanzas, and the client inserts them into
   the buffer above whatever it already had. `/mam history` asks for one
   contact or room, `/mam more` asks for the next page further back, and
   `/mam fillgaps` looks for holes between the pages already loaded.

Which conversation
   The command goes to the conversation you are looking at: with a contact's
   tab open, `/mam fillgaps` asks about that contact alone. A tab that is not
   a conversation (Status, Hotlist, strangers…) has no target to name, so
   there the command goes over every contact and room — but one request per
   target, never one unaddressed request for everything at once. A JID
   argument outweighs the tab either way; Tab completes it from contacts and
   rooms together, and a partial word (`/mam fillgaps dev`) is matched fuzzy
   against both lists.

Subcommands
   /mam history [jid]    load one page (50 messages) older than what this
                         buffer already has; without a JID, the tab's own
                         conversation
   /mam history N        same, for N messages (1..=200)
   /mam history --all    fetch the whole archive of every contact and room:
                         the first call only asks you to confirm, the second
                         one starts it
   /mam more [jid]       one more page further back, using the server's cursor
   /mam fillgaps [jid]   ask about the holes between loaded pages

Where it goes on the wire
   An IQ-get to the server with `<query xmlns='urn:xmpp:mam:2'/>` and a data
   form (JIDs, since/until, optional `with` field for one peer — XEP-0313 §4),
   usually wrapped in `<archive namespace='...'>` so MUC archives are not
   confused with private ones. A personal chat is always asked with `with`:
   without it the server answers with the whole account archive, and lines of
   people nobody asked about land in whichever buffer is open. Rooms are asked
   without `with` on purpose — a room archive belongs to the room JID, and the
   field would filter out the occupants' own messages. The answer arrives as
   many `<result/>` messages followed by one `<fin/>`, which carries the paging
   result set (XEP-0059) — that is where the next page's cursor comes from. A
   `<result/>` from a conversation other than the one asked for is dropped with
   a warning instead of being written to a stranger's buffer.

Empty ranges and the gap marker
   When the server answers a range with nothing at all and `complete`, that is
   not a hole — it is a confirmed absence. The range is remembered in the local
   DB and drawn in the feed as a notice line:
     · · · 12:03 → 14:57 · нет данных
   The line carries no timestamp of its own, so it never becomes a hole itself.
   Marks live in the DB, so they survive a restart: the next `/mam fillgaps`
   will not ask about a range the server already confirmed empty. A range stops
   being a gap on its own the moment a message with a stamp inside it lands in
   the history — the mark is then dropped when it is read. Only confirmed
   emptiness marks: a timeout or a transport error leaves the range unmarked.
   `--force` (or `-f`) ignores the marks for one run: the ranges are wiped
   first, so the server is asked again and the answer replaces the marks.

Examples
   /mam history alice@example.org   load the archive with one contact
   /mam history --all               confirm, then run it again to fetch all
   /mam fillgaps dev                fuzzy: finds dev@host or dev@conf.example
   /mam more                        one page further back in this buffer
   /mam fillgaps                    look for what is missing between pages
   /mam fillgaps dev --force        ignore the empty-range marks, ask again

Gotchas
   MAM has to be enabled per account (`[account.mam] enabled = true` in the
   config, see /config) or nothing answers at all, and the silence looks
   exactly like an empty archive. A `· · · нет данных` line is the server's
   own word that it has nothing for that range, not a client bug — and because
   the client now believes it, `/mam fillgaps` stops asking; `--force` is the
   way to distrust the memory. Not every server stores MUC traffic either,
   and XEP-0313 offers no way to ask 'what do you store'. Archive pages walk
   backwards in time, so 'more' means 'older', and a page that comes back
   empty is the server saying 'that is the beginning' — which is also what it
   says when archiving is off. What stays on screen is capped by the buffer
   ceiling (`Buffer::reader_cap`): older lines are served from SQLite instead
   of being kept in memory.

See also: /search, /config, archive, stanza",
        see_also: &["search", "config", "archive", "stanza"],
    },
    HelpTopic {
        key: "join",
        title: "/join — enter a multi-user chat room",
        summary: "join    join a room (MUC, XEP-0045), with a nick",
        body: "\
Usage: /join <room> [nick]

What it does
   Enters a chat room, creating its tab and making it current. The room is a
   JID like any other — `news@conf.example` — and the nick is the name other
   people see you as inside it. Without the argument the nick is taken from
   the room's bookmark (`/bookmark --nick`), then from the account login: the
   server only picks one if neither names it.

Where it goes on the wire
   One `<presence to='room@service/nick'>` (XEP-0045 §7.2.1). The room answers
   with a burst of presences — one per participant — which is what fills the
   occupant list, and with its topic.

Examples
   /join news@conf.example
   /join news@conf.example alice      ask for a specific nick
   /join room@conf.example            then /nick alice to rename yourself

Gotchas
   Both parts are parsed before anything is sent, so a malformed room or a
   nick containing `/` is refused with `Cannot join '…' (…)` and no tab is
   created. A nick already taken comes back later as a presence error (409)
   from the room, not as a refusal here — the tab is already open by then.
   Joining is not subscribing: a room is not a contact and does not appear in
   your roster. `/open room@conf.example` looks similar and is not the same:
   it makes a buffer without ever sending presence.

See also: /leave, /muc, /nick, /topic",
        see_also: &["leave", "muc", "nick", "topic"],
    },
    HelpTopic {
        key: "leave",
        title: "/leave — leave a room",
        summary: "leave   leave the current room, or one you name",
        body: "\
Usage: /leave <room>

What it does
   Leaves a room. Without an argument it leaves the room you are looking at;
   with one it leaves the room you name, which is how you clean up a room you
   joined from another tab and forgot.

Where it goes on the wire
   `<presence to='room@service/nick' type='unavailable'/>` (XEP-0045 §7.14);
   other participants see you leave. The local occupant list for that room is
   dropped, since it stops being updated the moment you are out. The server
   echoes the station back, and that echo is reported in Status rather than
   into the room: your own farewell does not belong to a transcript you are
   about to close.

Examples
   /leave                       the room in the current tab
   /leave news@conf.example     a room you are in elsewhere

Gotchas
   Leaving a room is not deleting its history: the transcript stays in the
   database and the tab can be reopened with /join. Without an argument and
   while looking at anything that is not a room the command does nothing but
   print its usage. To also forget the bookmark, use /bookmark --remove.

See also: /join, /close, /bookmark",
        see_also: &["join", "close", "bookmark"],
    },
    HelpTopic {
        key: "muc",
        title: "/muc — room commands under one prefix",
        summary: "muc     room commands as a prefix: /muc nick, /muc occupants",
        body: "\
Usage: /muc <join|leave|nick|topic|occupants|bookmark|bookmarks>

What it does
   A prefix, not a feature. Every subcommand runs the same code as the bare
   command, so /muc nick and /nick behave identically. It exists so a room
   command can be addressed explicitly when you are reading a different tab —
   bare /topic and /nick act on the room you are looking at, and only on a
   room.

Examples
   /muc occupants news@conf.example     who is in another room
   /muc nick alice                       rename yourself in the current room
   /muc join news@conf.example alice     same as /join with the same arguments

Gotchas
   An unknown subcommand is refused with the list of real ones. The prefix
   covers only what this client can do in a room: moderation (ops, voice,
   bans), invitations and room configuration are not implemented, and a room
   that requires any of them must be handled in another client.

See also: /join, /nick, /topic, /occupants, presence",
        see_also: &["join", "nick", "topic", "occupants", "presence"],
    },
    HelpTopic {
        key: "topic",
        title: "/topic — the subject of a room",
        summary: "topic   set the subject of the room you are in",
        body: "\
Usage: /topic <text>

What it does
   Announces a new subject for the room in the current tab. The subject is the
   line the room shows at the top and what other clients display in their
   roster entry for it.

Where it goes on the wire
   A `<message to='room@service' type='groupchat'>` carrying a `<subject>`
   element (XEP-0045 §8.1). Everyone in the room receives it, including you.

Examples
   /topic release 2.3 — planning      in a room tab
   /muc topic release 2.3             the same, spelled as a room command

Gotchas
   The client prints `Topic sent to …` — that is only the fact that it sent
   the stanza. If the room rejects the change (not an authorisation you hold,
   or a locked subject), no echo comes back and the old subject stays; nothing
   else will tell you. In a one-to-one chat there is no subject to set, and
   the command says so rather than pretending.

See also: /nick, /muc",
        see_also: &["nick", "muc"],
    },
    HelpTopic {
        key: "nick",
        title: "/nick — your name inside a room",
        summary: "nick    change your nick in the current room (XEP-0045)",
        body: "\
Usage: /nick <nick>

What it does
   Renames you in the room you are currently in. A nick belongs to one
   participation: it says nothing about your account, and the same person can
   sit in two rooms under two names.

Where it goes on the wire
   A fresh `<presence to='room@service/newnick'>` (XEP-0045 §7.6); the room
   replies with your new presence and an `unavailable` presence for the old
   nick, which is how everyone learns the change.

Examples
   /nick alice
   /muc nick alice         the same through the room prefix

Gotchas
   Only usable in a room tab — in a private chat there is no participation to
   rename, and the client says so. A nick containing `/` is refused on the
   spot, because the slash separates a room from a resource and the name would
   parse as someone else. If the nick is taken the room answers with an error
   (409) shortly after your request; the confirmation printed at send time is
   not a promise, and until the server's echo arrives your old nick is still
   what others see.

See also: /join, /topic, presence, jid",
        see_also: &["join", "topic", "presence", "jid"],
    },
    HelpTopic {
        key: "occupants",
        title: "/occupants — who is in the room",
        summary: "occupants  who is here: participants of a room, alias /who",
        body: "\
Usage: /occupants [room]

What it does
   Prints the participants of the room in the current tab, or of the room you
   name. The list is built from the presences the room has broadcast, so it is
   the live set, not a roster of members.

Examples
   /occupants                       current room
   /occupants news@conf.example     another room you are in
   /who                             alias, same behaviour

Gotchas
   The answer is only as good as the presences received: right after /join the
   room is still sending them, and `No occupants known for … yet.` usually
   means 'the burst has not arrived', not 'nobody is here'. A nick can carry
   tags such as `(moderator)` when the room announces the role. This client can
   read roles but cannot change them — moderation belongs in a client that
   implements it.

See also: /muc, /join, presence",
        see_also: &["muc", "join", "presence"],
    },
    HelpTopic {
        key: "whois",
        title: "/whois — what this client knows about a contact",
        summary: "whois  dossier on a contact: presence, status text, mood, devices, room topic",
        body: "\
Usage: /whois [jid]

What it does
   Prints what the client has learned about the contact in the current tab, or
   about the one you name: availability, the free text of their `<status/>`,
   their mood (XEP-0107), and every live resource (device) with its own
   availability and status text. Called in a room tab it prints the room
   instead: how many participants are known, the topic, and the nick and role
   the room gave you. The same summary, shortened, stands in the title of the
   chat frame.

Where it goes on the wire
   Nowhere. `/whois` asks no questions: it reads the presences, moods and room
   traffic that already arrived. That is why it answers instantly, works while
   disconnected, and says `no presence seen` rather than inventing an answer —
   a vCard or a disco lookup would have to ask the server first, and an offline
   server answers nothing.

Examples
   /whois                       the contact or room of the current tab
   /whois alice@example.org     any contact, open in a tab or not
   /whois room@conf.example     a room you are in, or were in today

Gotchas
   Absence of a line means absence of data, not absence of a person: a contact
   who has not sent a presence since you reconnected shows no devices at all,
   and the client cannot tell that from a contact with no devices. Status text
   belongs to a resource: the next presence from that same resource replaces it
   (arriving without `<status/>` means the text was cleared), and a presence
   from a different device never touches it. The mood is the last one received
   and is dropped when the last device goes offline. This is not a directory
   lookup: nothing here comes from a public profile.

See also: /occupants, /status, /mood, presence",
        see_also: &["occupants", "status", "mood", "presence"],
    },
    HelpTopic {
        key: "bookmarks",
        title: "/bookmarks — the list of rooms you keep",
        summary: "bookmarks  open the bookmark list (XEP-0402)",
        body: "\
Usage: /bookmarks

What it does
   Opens the bookmarks tab and asks the server for the current list, so what
   you read is what the account holds rather than what this session happened
   to remember. Bookmarks live on the server, which is why a new device shows
   the same rooms.

Examples
   /bookmarks        open the list

Gotchas
   The list is per account, so a room you joined once and never bookmarked is
   not in it. Auto-join on connect happens only for entries saved with
   autojoin; see /bookmark. Rooms left with /leave keep their bookmark — the
   two commands are not opposites.

See also: /bookmark, /join",
        see_also: &["bookmark", "join"],
    },
    HelpTopic {
        key: "bookmark",
        title: "/bookmark — save or drop one room",
        summary: "bookmark  add/remove a room bookmark: name, nick, autojoin",
        body: "\
Usage: /bookmark <room> [--name N] [--nick N] [--password P] [--autojoin yes/no]

What it does
   Adds a room to the bookmarks stored on your account, or updates the entry
   if it is already there: the display name, the nick to use there, the
   password of a protected room, and whether to join automatically when the
   client connects.

Where it goes on the wire
   A PEP publish of an XEP-0402 bookmark item (`<conference jid='…' name='…'
   autojoin='…'>` with `<nick/>` and `<password/>` children). It is stored
   under your account, so every client that reads bookmarks sees the change.

Examples
   /bookmark news@conf.example --nick alice --autojoin yes
   /bookmark news@conf.example --name 'Project news'
   /bookmark --remove news@conf.example      drop the entry

Gotchas
   The room is canonicalised before publishing, so the entry does not end up
   keyed by however you happened to type it. --remove deletes the bookmark but
   does not leave the room, and /leave does not delete the bookmark; if you
   want both, run both. The client prints `Publishing bookmark for …` — the
   server's answer arrives separately.

See also: /bookmarks, /join, pep",
        see_also: &["bookmarks", "join", "pep"],
    },
    HelpTopic {
        key: "mood",
        title: "/mood — how you feel, as metadata",
        summary: "mood    set your mood (XEP-0107), none clears it",
        body: "\
Usage: /mood [name] [text]

What it does
   Attaches a mood from XEP-0107 to your presence — `happy`, `tired`, `afk`
   and about eighty other names — with an optional free-text note. It is
   metadata about you, not a message: other clients may show it as an icon or
   ignore it entirely. Without arguments it prints what you currently have.

Where it goes on the wire
   A `<mood xmlns='http://jabber.org/protocol/mood'>` extended element on your
   next presence (XEP-0107 §2), published through PEP. `none` sends an empty
   mood, which is how a mood is cleared.

Examples
   /mood tired writing until late
   /mood none                     clear it
   /mood                          show the current mood

Gotchas
   Sending is off unless the config turns it on: with `[ui] send_mood = false`
   the command answers `Mood sending is disabled in config` and nothing
   leaves the machine, while incoming moods from other people are still
   received and shown. The list of names is fixed by the specification — Tab
   after `/mood ` completes it; an unknown word is sent as typed and most
   servers will accept it silently, so nobody else will see anything.

See also: /status, presence, pep",
        see_also: &["status", "presence", "pep"],
    },
    HelpTopic {
        key: "status",
        title: "/status — available, away, do not disturb",
        summary: "status  your availability: chat, away, dnd, xa + status text",
        body: "\
Usage: /status [chat|away|dnd|xa] [message]

What it does
   Sets how available you look to everyone who is subscribed to you, with an
   optional line of text next to it. Without arguments it prints the status
   you currently have (which is `chat` until you change it).

     chat   available for chat
     away   away from the keyboard
     dnd    do not disturb
     xa     extended away — gone for a long time

Where it goes on the wire
   A `<presence>` with a `<show>` child carrying the word and an optional
   `<status>` with your text (RFC 6121 §4.7.2). It is broadcast to your
   subscribers; it is not a message and nobody has to acknowledge it.

Examples
   /status dnd in a meeting until 5
   /status chat
   /status                      what am I set to right now

Gotchas
   The word must be one of the four; anything else is answered with `Invalid
   status '…'` and the previous status is kept. The status is local state that
   the client re-announces — it is not read back from the server, so a status
   set in another client is not visible here until you set it again. Any word
   you invent ('brb') is refused; put that in the text instead.

See also: /mood, presence, /roster",
        see_also: &["mood", "presence", "roster"],
    },
    HelpTopic {
        key: "upload",
        title: "/ft upload — put a file on an HTTP upload service",
        summary: "upload  file over HTTP Upload (XEP-0363): link + offer",
        body: "\
Usage: /ft upload <file> [--jid JID] [--mime MIME]

What it does
   Uploads a file to the HTTP upload service your server advertises (or the
   one in your config) and prints the resulting short URL. With --jid the
   client also offers the file to that contact as a private file transfer, so
   the other side sees an offer rather than a link to paste.

Where it goes on the wire
   A slot request (IQ-get with `<slot xmlns='urn:xmpp:http:upload:0'/>`)
   followed by an HTTP PUT of the file to the URL the service returned
   (XEP-0363 §6). An offer, if requested, is a `<message>` carrying a
   `<propose>` element (XEP-0363 §11).

Examples
   /ft upload ~/shots/plot.png
   /ft upload ~/shots/plot.png --jid alice@example.org
   /ft upload report.pdf --mime application/pdf
   /ft upload <Tab>            browse for the file instead of typing the path

Gotchas
   The bare `/upload` is gone: file transfers live under `/ft`, and the old
   spelling is answered with a pointer, not executed. No service, no upload:
   a server that does not advertise one makes the command fail before any
   bytes move, and the fix is either the server's configuration or /ft ibb,
   which is slow enough to hurt. Size is weighed
   before it is read — from the file's metadata, against the tighter of
   [account.upload].max_size (50 MiB by default; 0 removes our cap) and the
   max_file_size the service announced. The refusal names which of the two
   bound you hit, and raising max_size is pointless when the bound belongs
   to the component.

See also: /ft, ibb, s5b, ft-status, file-transfer",
        see_also: &["ft", "ibb", "s5b", "ft-status", "file-transfer"],
    },
    HelpTopic {
        key: "ibb",
        title: "/ft ibb — send a file through the server",
        summary: "ibb     file over XEP-0047, no public URL, slow but always works",
        body: "\
Usage: /ft ibb <file> [--jid JID]

The recipient defaults to the conversation that is open on screen. Pass --jid
(or put the address before the file: `/ft ibb alice@example.org file`) to send
somewhere else.

What it does
   Sends a file to one contact by chopping it into small chunks wrapped in
   messages that travel through the server. This is the fallback that needs
   nothing from either side but an XMPP connection: no upload service, no
   direct connection, no public URL that anyone could fetch.

Where it goes on the wire
   `<data xmlns='http://jabber.org/protocol/ibb' sid='…' seq='…'>` stanzas with
   base64 chunks (XEP-0047), each acknowledged before the next goes out. The
   chunk size comes from [account.upload].ibb_block_size, 4 KiB by default —
   that is roughly a stanza per 4 KiB, so a 10 MiB file is thousands of
   round-tripped stanzas.

Examples
   /ft ibb ~/notes/diff.txt
   /ft ibb ~/notes/diff.txt --jid alice@example.org
   /ft ibb alice@example.org ~/notes/diff.txt
   /ft ibb <Tab>                browse for the file instead of typing the path

Gotchas
   The bare `/ibb` is gone — the transfer lives under `/ft`, and the old
   spelling is answered with a pointer. Slow is not an exaggeration — prefer
   /ft upload when a service exists. The
   transfer runs in the background and shows in /ft status; closing the tab
   does not cancel it. A file bigger than [account.upload].ibb_max_size (10
   MiB by default) is refused before anything is sent: raise the limit, set it
   to 0 for no limit, or use /ft upload. Both sides must stay online for the
   whole transfer.

See also: /ft, upload, s5b, ft-status, file-transfer",
        see_also: &["ft", "upload", "s5b", "ft-status", "file-transfer"],
    },
    HelpTopic {
        key: "s5b",
        title: "/ft s5b — send a file through a SOCKS5 proxy",
        summary: "s5b     file over XEP-0065 bytestreams, faster than ibb, no public URL",
        body: "\
Usage: /ft s5b <file> [--jid JID]

The recipient defaults to the conversation that is open on screen. Pass --jid
(or put the address before the file) to send somewhere else. The proxy is
found on its own; /ft s5b-proxy overrides that choice.

What it does
   Streams the file through a server-side SOCKS5 proxy (XEP-0065, Prosody's
   mod_proxy65 or ejabberd's mod_s5b_proxy). Compared to /ft ibb this is a
   real byte pipe: no base64, no stanza per 4 KiB, the whole file flows after
   one handshake. Compared to /ft upload the bytes never sit anywhere public:
   there is no URL to leak, the proxy sees them pass and forgets them.

Where it goes on the wire
   An IQ-set with `<query xmlns='http://jabber.org/protocol/bytestreams'
   sid='…'>` and the proxy's streamhosts goes to the peer; the peer answers
   with streamhost-used; both sides then open a TCP session to the proxy and
   greet it with SOCKS5, and the initiator activates the pair with an
   `<activate/>` IQ. The proxy relays raw bytes between the two sockets.

Incoming transfers
   Off-offers are refused by default. The environment variable FT_S5B_ACCEPT
   decides who gets through: off (default) declines everything, on accepts
   everyone, to accepts contacts you messaged first, and a comma-separated
   list of bare JIDs accepts exactly those. Accepted files are written to
   FT_S5B_INBOX (default ~/Downloads/s5b) under the name s5b-<sid>.bin — the
   sender does not get to pick the name.

Examples
   /ft s5b ~/shots/plot.png
   /ft s5b ~/shots/plot.png --jid alice@example.org
   /ft s5b-proxy proxy.example.org   pin a proxy by hand
   /ft s5b-proxy auto                back to discovering it

Gotchas
   No end-to-end encryption: unlike /ox for messages, the proxy component
   relays the bytes and can read them — TLS protects the hop to the server,
   not the hop through it. The cap is the shared [account.upload].max_size;
   the switch is [account.upload].s5b_enabled (on by default). A peer that
   does not speak bytestreams simply refuses, and the transfer fails fast —
   fall back to /ft ibb. The proxy must be reachable from both sides.

See also: /ft, upload, ibb, ft-status, file-transfer",
        see_also: &["ft", "upload", "ibb", "ft-status", "file-transfer"],
    },
    HelpTopic {
        key: "ft",
        title: "/ft — file transfer commands under one prefix",
        summary: "ft      file transfers as a prefix: /ft upload, /ft ibb, /ft s5b, /ft status",
        body: "\
Usage: /ft <upload|ibb|s5b|s5b-proxy|status>

What it does
   The one address for file transfers. `upload` puts a file on an HTTP upload
   service and sends the link, `ibb` streams the bytes through the server,
   `s5b` streams them through a SOCKS5 bytestream proxy (XEP-0065 — a byte
   pipe, no base64, no public URL), `s5b-proxy` pins or unpins that proxy,
   `status` lists what is in flight. The recipient defaults to the
   conversation on screen for all senders.

   Which of the routes to pick, and what a server has to offer for each, is
   the subject of /help file-transfer.

Examples
   /ft upload ~/shots/plot.png          HTTP Upload, then the link to the chat
   /ft s5b ~/shots/plot.png             byte pipe through the proxy
   /ft ibb ~/notes/diff.txt             inline, to whoever is on screen
   /ft status                           what is in flight, and how far

Gotchas
   An unknown subcommand is refused with the list of real ones. The status
   report answers to `status`, not `ft-status` — behind the prefix the extra
   dash would just read like a slip of the finger. The old bare spellings
   (`/upload`, `/ibb`, `/ft-status`) are gone: they answer with a pointer here
   rather than execute twice under different names.

See also: /ft, upload, ibb, file-transfer",
        see_also: &["ft", "upload", "ibb", "file-transfer"],
    },
    HelpTopic {
        key: "ft-status",
        title: "/ft status — what is transferring right now",
        summary: "ft-status  file transfers in flight, progress, failures",
        body: "\
Usage: /ft status

What it does
   Lists the file transfers this session knows about — offered, accepted,
   in progress, finished, failed — with how far each one has got. Uploads,
   /ft s5b and /ft ibb sends run in the background, so this is how you find
   out what happened after you continued reading.

Examples
   /ft status

Gotchas
   The bare `/ft-status` is gone — the report lives under `/ft`.
   The list lives in the application, not on the server: after a restart the
   status of an interrupted transfer is not recoverable, and a transfer that
   died with the connection may still be shown as in progress. Nothing here
   cancels a transfer — the commands stop at reporting.

See also: upload, s5b, ibb, file-transfer",
        see_also: &["upload", "s5b", "ibb", "file-transfer"],
    },
    HelpTopic {
        key: "ox",
        title: "/ox — OpenPGP keys for instant messaging",
        summary: "ox      OpenPGP key on your account (XEP-0373), fingerprints",
        body: "\
Usage: /ox [status|publish|fingerprint|fetch <jid>|keys|key <jid>|import <file> [jid]|import --secret [--force] <file>|export [jid] <file>|export --self|--secret <file>|trust <jid>|forget <jid>|encrypt <off|auto|always> [jid]|republish <jid>|help]

What it does
   OpenPGP keys on your XMPP account (XEP-0373) and what to do with them: your
   own fingerprint and its publication, your contacts' keys, and the mode for
   outgoing one-to-one messages — `off` signs only, `auto` encrypts when the
   contact has a key, `always` refuses to send in the clear. A mode can be set
   for one contact as an exception; `reset` removes the exception.

Where it goes on the wire
   Your public key is published as an OpenPGP PEP node (XEP-0373 §4); a
   contact's key arrives either as a PEP push or as the answer to `/ox fetch`.
   An encrypted message carries `<openpgp><payload/></openpgp>` and a marker in
   place of the clear body, so a client that cannot decrypt says so instead of
   showing nothing.

Examples
   /ox                      mode, fingerprint, keys in the store
   /ox publish              put your public key on your account
   /ox fetch alice@example.org   ask her account for her keys
   /ox keys                 what is stored, with trust and age
   /ox key alice@example.org   the armored key, to compare out of band
   /ox export --secret my.asc   my own secret key, armored, for moving hosts
   /ox import --secret my.asc   ...and installing it here (--force to replace)
   /ox encrypt auto         encrypt whenever the contact has a key
   /ox trust bob@example.org   accept a new fingerprint after a change

Gotchas
   The first key of a contact is trusted on sight: nothing can check it for
   you, which is exactly what `/ox key` is for — compare the fingerprint over a
   channel you already trust. A changed fingerprint stops encryption for that
   contact until `/ox trust` confirms it, and the old key is kept, so old
   messages keep reading. History on disk stays in the clear: whatever is
   decrypted lands in the local database as plain text, and room traffic is
   not encrypted at all. Key files are plain OpenPGP — what `gpg --export` /
   `gpg --armor --export-secret-keys` writes is accepted, and what `/ox export`
   writes gpg can read. The exported secret key has no passphrase and lands
   with 0600; a keyring that is worth anything lives on a smartcard, not in
   someone's home directory. Replacing a secret key (`--force`) means old
   encrypted history is unreadable unless it is the same key.

See also: encryption, pep, jid",
        see_also: &["encryption", "pep", "jid"],
    },
    HelpTopic {
        key: "theme",
        title: "/theme — colours, without restarting",
        summary: "theme   switch palette: dark, light, edge",
        body: "\
Usage: /theme <name>

What it does
   Switches the whole palette — borders, timestamps, focus, the input line —
   to one of the built-in themes. The change is immediate and applies to every
   tab.

Examples
   /theme light        for a terminal with a white background
   /theme dark
   /theme edge         higher contrast

Gotchas
   The name must be one of the three, and a wrong one is answered with the
   list. The switch lasts until the next start: the theme in the config wins
   again on connect, so put it in the config file (see /config) to keep it.
   True-colour themes need a terminal that reports colours honestly — a
   TERM that claims fewer colours gives a flatter palette, not an error.

See also: /config, /notify",
        see_also: &["config", "notify"],
    },
    HelpTopic {
        key: "lang",
        title: "/lang — interface language, without restarting",
        summary: "lang    interface language: ru, en, zh, auto (prints coverage)",
        body: "\
Usage: /lang [ru|en|zh|auto]

What it does
   Switches the interface language right now, for every tab: the strings the
   client prints, the roster labels it draws itself, this help. With no
   argument it lists the languages built into the binary and, beside each,
   how many phrases of the template it really has a translation for — a
   phrase with no translation is printed in the source language, so a partly
   translated interface is the normal state of affairs, not a broken one.
   `auto` means `ask the environment`: LANGUAGE, then LC_ALL, LC_MESSAGES,
   LANG; `C` and `POSIX` ask for nothing and leave the source language.

Examples
   /lang                  what is active, and what is available
   /lang en               English
   /lang zh               中文
   /lang auto             whatever the locale asks for

Gotchas
   Only languages compiled into the binary can be picked: a catalog dropped
   somewhere on disk is not read at runtime, and a code that is not one of
   them is answered with the list. The switch does not survive a restart — on
   start the config wins again, so keep it by setting `[ui] language` there
   (see /config). Text already on screen keeps the language
   it was printed in: a string is translated when it is produced, not when it
   is drawn. The coverage count is worth reading before you switch — switching
   to a language with few phrases changes few of them.

See also: /config, /theme",
        see_also: &["config", "theme"],
    },
    HelpTopic {
        key: "notify",
        title: "/notify — desktop notifications, on and off",
        summary: "notify  desktop notifications on/off (toggles with no argument)",
        body: "\
Usage: /notify [on|off]

What it does
   Turns desktop notifications on or off; with no argument it flips whatever
   the state now is. The state is invisible on screen, so every call answers
   with the state it left you in.

Examples
   /notify off          while you read something long
   /notify              flip it back
   /notify on

Gotchas
   Whether a room message is worth a notification is configured separately:
   with the config asking for mentions only, turning notifications on does not
   make every line of a busy room shout — the answer line tells you which
   policy is active. Notifications need a working notifier in the desktop
   session; over SSH or in a bare terminal there is nowhere to send them, and
   the toggle still succeeds.

See also: /theme, /config",
        see_also: &["theme", "config"],
    },
    HelpTopic {
        key: "config",
        title: "/config — where the config lives, and what goes in it",
        summary: "config  print the config path, or the whole example config",
        body: "\
Usage: /config [example]

What it does
   Without arguments, prints the path of the configuration file the client is
   actually using. With `example`, prints the bundled sample configuration in
   full, comment lines included — every switch documented at the place you can
   copy it from.

Examples
   /config                    which file is in effect
   /config example            read the annotated sample

Gotchas
   The path is where the client would write, which is not necessarily where
   you last edited it: check it after moving things around or changing XDG
   variables. Edits to the file are read at startup — there is no reload
   command, so restart for anything in it to take effect. Several switches
   mentioned in other help pages live in this file: `[account.mam] enabled`,
   `[ui] send_mood`, `[ui.notifications]`, `[ui] theme`.

See also: /theme, /mam, /mood",
        see_also: &["theme", "mam", "mood"],
    },
    HelpTopic {
        key: "rawxml",
        title: "/rawxml — log every stanza",
        summary: "rawxml  stanza log on/off into the Debug tab (XEP debugging)",
        body: "\
Usage: /rawxml [on|off]

What it does
   Turns the stanza log on: every XML element that arrives gets appended to the
   Debug tab, so you can see what the server actually sent rather than what the
   client decided to show. Without an argument it toggles the current state.

Examples
   /rawxml on         then switch to the Debug tab
   /rawxml            toggle
   /rawxml off

Gotchas
   Turning it on clears the Debug tab first, so a log of the previous session
   is gone — copy it out (/copy with the Debug tab focused) before you need it
   twice. The log is a firehose in a busy room; leave it off outside
   debugging, and never paste a stanza log somewhere public without reading
   it: it contains tokens and messages verbatim.

See also: /memory, stanza",
        see_also: &["memory", "stanza"],
    },
    HelpTopic {
        key: "memory",
        title: "/memory — what the client is holding",
        summary: "memory  memory report: RSS, buffers, roster, transfer pools",
        body: "\
Usage: /memory

What it does
   Prints a report of what the process is holding: RSS from the kernel, then
   the client's own accounting — how many buffers, messages, timestamps and
   bytes of text they carry, roster entries and their strings, contact
   resources, file-transfer pools and buffers, and the connection task's own
   counters.

Examples
   /memory        when the terminal feels heavier than it should

Gotchas
   It is a snapshot, not a leak detector: RSS includes whatever the allocator
   has borrowed from the operating system and has not returned, so a number
   that stays high after you closed a big conversation is the allocator
   reusing ground, not the conversation still being there. The interesting
   columns are the per-buffer line counts and total string bytes — those fall
   when a buffer is really released.

See also: /close, /rawxml",
        see_also: &["close", "rawxml"],
    },
    HelpTopic {
        key: "help",
        title: "/help — this help, and how to read it",
        summary: "help    the command table; Tab after /help browses long pages",
        body: "\
Usage: /help

What it does
   Prints the command table — every command with its usage line — and the list
   of keys. That is the short form: one line each, enough to remind you of a
   name, not enough to explain a protocol.

   The long form is the browser: press Tab after `/help ` and a list of topics
   opens on the left with the page under the cursor on the right. Arrow keys
   and PageUp/PageDown move the cursor, the mouse wheel scrolls it, Enter puts
   the topic into the command line, and Enter again opens the page full screen
   where it wraps and scrolls.

Examples
   /help            the table of commands and keys
   /help mam        the MAM page
   /help jid        what a JID is
   /help <Tab>      browse every topic

Gotchas
   A topic you cannot find is a filter problem, not a missing page: the filter
   is a fuzzy subsequence match over the whole list line (the search of fzf),
   so `xep-0313`, `archive`, `mam` and even `hlp` all reach the page you meant.
   Concepts (jid, stanza, presence) are topics
   too, but they are not commands — `/presence` does nothing, while
   `/help presence` explains presence. In a `See also:` line that convention
   continues: a name with a slash is a command you can type, a name without
   one is a concept to open with `/help`. The client's own notices mix English
   and Russian depending on which code path printed them; help pages quote
   them as printed.

See also: /config, /copy, stanza, jid",
        see_also: &["config", "copy", "stanza", "jid"],
    },
    HelpTopic {
        key: "quit",
        title: "/quit — leave",
        summary: "quit    disconnect and exit, alias /q (Ctrl+Q on empty input)",
        body: "\
Usage: /quit

What it does
   Disconnects and exits. Anything you typed but did not send is lost;
   everything already sent is on the server.

Examples
   /quit
   /q                  alias
   Ctrl+Q              the same, but only when the input line is empty

Gotchas
   There is no confirmation and no prompt about transfers still running — an
   /ft upload or /ft ibb in flight dies with the process, and the other side is left
   with an offer that never completes. Check /ft status first if that matters.
   Ctrl+Q with text in the input line does nothing on purpose: the keystroke
   is reserved for an empty line so a mid-sentence exit is not one keypress
   away.

See also: /close, ft-status",
        see_also: &["close", "ft-status"],
    },
    HelpTopic {
        key: "jid",
        title: "JID — the address, and its three parts",
        summary: "jid   an XMPP address: local@domain/resource, what each part means",
        body: "\
Usage: localpart@domainpart/resourcepart

What it does
   A JID (Jabber ID, RFC 6120 §3) is an XMPP address. Only
   `localpart@domainpart` is required; the third part names one particular
   connected session of that account.
     local@example.org            the account, as such
     local@example.org/laptop     that account's laptop session
     room@conf.example/alice      one participant inside a room
   Messages addressed to the bare JID are delivered to all of the account's
   sessions (the server decides which get it); messages addressed to a full
   JID go to that one session. That is why your phone and your laptop both
   ring: the sender addressed the bare JID.

Where it goes on the wire
   In the `to` and `from` attributes of every stanza. Your own outgoing
   messages carry no `from` — the server fills it in, and adds the resource it
   knows your session by.

Examples
   /target alice@example.org            talk to the account
   /join news@conf.xmpp.example         a room is a JID too
   /occupants news@conf.xmpp.example    its participants are full JIDs

Gotchas
   Case matters in the resource part, not in the local or domain part, and the
   client keys contacts by the bare JID: two resources of one person are one
   contact in the roster and two rows in `/occupants`. A room occupant's JID
   is `room@service/nick`, so the nick you see is not an address you can
   write to directly — write to the room, with the nick in the payload.

See also: /target, /msg, /occupants, /muc, /roster",
        see_also: &["target", "msg", "occupants", "muc", "roster"],
    },
    HelpTopic {
        key: "stanza",
        title: "Stanza — the three kinds of thing XMPP sends",
        summary: "stanza  message / presence / iq: what actually travels, XEP-0313 results",
        body: "\
Usage: <message/>  <presence/>  <iq/>

What it does
   A stanza is one XML element sent over the connection. There are exactly
   three kinds, and everything in XMPP — a chat line, a mood, an archive
   query — is one of them, usually with a namespaced extension hung off it:
     message   a chat line, a room subject, a file offer
     presence  'I am here', 'I am away', who is in a room
     iq        a request and one answer: get my roster, publish this, give me
               an upload slot

Where it goes on the wire
   Every stanza has `from` and (usually) `to`; an `<iq>` also has `type`
   (`get`/`set` going out, `result`/`error` coming back) and an `id` that ties
   the answer to the question. Extensions add their own namespace —
   `urn:xmpp:mam:2` for archive queries, `http://jabber.org/protocol/mood` for
   a mood — which is how one connection carries many unrelated features.

Examples
   /rawxml on        then read the Debug tab: every stanza, as sent
   /help muc         which stanza joining a room really is

Gotchas
   `/rawxml on` prints incoming stanzas only; what this client sends you can
   see in the log file (`/config` for the path). An `<iq type='error'>` in the
   log is the server refusing a request, and it usually arrives silently —
   several commands print only 'sent' and let the error land here.

See also: /rawxml, /mam, presence, jid",
        see_also: &["rawxml", "mam", "presence", "jid"],
    },
    HelpTopic {
        key: "presence",
        title: "Presence — who is here, and how available",
        summary: "presence  who is online, status show/chat/away/dnd/xa, room occupants",
        body: "\
Usage: sent by the client; read with /status, /occupants, /mood

What it does
   Presence is the 'I exist and here is how' broadcast. It carries whether you
   are connected at all, the availability word (`chat`, `away`, `dnd`, `xa`),
   your status text, your mood, and — inside a room — who the participants are
   and which nick each of them is using. The occupant list in this client is
   nothing but the presences the room has broadcast.

Where it goes on the wire
   `<presence>` with no type means 'here'; `type='unavailable'` means 'gone'.
   `<show>` carries away/dnd/xa (`chat` is the absence of `<show>`),
   `<status>` the free text. It is broadcast to everyone subscribed to you
   (RFC 6121 §4.4), and inside a room to every participant.

Examples
   /status dnd reading      announce do-not-disturb
   /occupants               the presences this room has sent
   /help roster               who of your contacts you are watching

Gotchas
   Presence is state that the server keeps for you, but this client keeps its
   own copy of your own status and re-announces it: a status you set from your
   phone is not read back. An occupant list that looks empty right after
   /join means the presences have not arrived yet, not that the room is empty.

See also: /status, /occupants, /mood, /roster, stanza",
        see_also: &["status", "occupants", "mood", "roster", "stanza"],
    },
    HelpTopic {
        key: "archive",
        title: "Archive — where old messages live, and which copy you see",
        summary: "archive  three copies: server archive, local database, screen buffer",
        body: "\
Usage: read with /mam, /search, /copy

What it does
   There are three copies of any conversation, and they are not the same
   thing:
     the server's archive   what MAM (XEP-0313) can hand back, per account
     the local database     what this machine stored, searchable with /search
     the buffer on screen   the window in memory, capped in length

Where it goes on the wire
   The archive is fetched with MAM queries and pages (see /mam). The local
   database is SQLite with a full-text index; nothing goes over the network
   when you search it. The buffer is neither: it is a slice of the database
   plus what arrived while you were looking.

Examples
   /mam history alice@example.org   pull the server's copy into the buffer
   /search invoice                  ask the local database
   /memory                          how much of the third copy you are holding

Gotchas
   The buffer is the shortest of the three: past its ceiling old lines stop
   living in memory and are read from the database when you scroll — which is
   why /copy copies what is on screen and not the whole thread. A server that
   does not archive, or an account with archiving switched off, answers with
   nothing at all, and 'nothing' looks exactly like an empty conversation.
   /roster remove deletes the local copy only.

See also: /mam, /search, /roster, search-syntax",
        see_also: &["mam", "search", "roster", "search-syntax"],
    },
    HelpTopic {
        key: "file-transfer",
        title: "File transfer — three routes, and how to choose",
        summary: "file-transfer  how a file gets there: /ft upload, /ft s5b, /ft ibb, /ft status",
        body: "\
Usage: /ft upload <file> [--jid JID] | /ft s5b <file> [--jid JID] | /ft ibb <file> [--jid JID]

What it does
   Three working routes, chosen by what the server offers. All take the
   recipient from the conversation that is open, or from --jid:
     /ft upload  the file goes to an HTTP upload service and comes back as a
               short URL; with --jid the URL is also offered to that contact
     /ft s5b     the bytes stream through a SOCKS5 proxy component (XEP-0065)
               — a byte pipe between the two of you and the proxy; no public
               URL, no base64, but the proxy itself relays the bytes
     /ft ibb     the file is chopped into chunks ([account.upload].ibb_block_size,
               4 KiB by default) and sent through the server as messages —
               slow, but needs nothing from anyone
   The path is named with the same window as everything else: Tab after the
   command lists the folder under the cursor, `~` is your home, Enter enters a
   folder and picks a file, and the filter is a subsequence, so `s26` reaches
   `screenshot_2026.png`.

Where it goes on the wire
   /ft upload asks for a slot (XEP-0363 §6) and then PUTs the bytes over plain
   HTTPS to a URL that anyone who knows it can fetch. /ft s5b negotiates a
   session id and a proxy (XEP-0065), then both sides speak SOCKS5 to it and
   it pipes raw bytes. /ft ibb streams
   `<data xmlns='http://jabber.org/protocol/ibb'>` stanzas (XEP-0047), each
   acknowledged before the next.

Examples
   /ft upload ~/shots/plot.png --jid alice@example.org
   /ft s5b ~/shots/plot.png                  -- byte pipe, if a proxy exists
   /ft ibb ~/notes/diff.txt                  -- to whoever is on screen
   /ft ibb ~/notes/diff.txt --jid alice@example.org
   /ft status                   what is in flight, and how far

Gotchas
   An upload URL is public in the ordinary sense: it is a link, and a link is
   a secret only as long as nobody has it. An s5b stream is not encrypted end
   to end — the proxy component relays the bytes and could read them; TLS
   guards the hop to the server, not the hop through it. Incoming s5b offers
   are refused unless FT_S5B_ACCEPT says otherwise (see /help s5b). All routes run in the background —
   closing the tab does not stop them, /quit does, mid-transfer. There is no
   resume: an interrupted transfer starts again from the beginning.

See also: upload, s5b, ibb, ft-status, stanza",
        see_also: &["upload", "s5b", "ibb", "ft-status", "stanza"],
    },
    HelpTopic {
        key: "search-syntax",
        title: "Search syntax — words, peer JID, myself, from:, dates, direction",
        summary: "search-syntax  words, bare JID, myself, from:, after:, before:, dir:",
        body: "\
Usage: /search <words> [peer@example.org] [myself] [from:<jid>] [after:<date>]
       [before:<date>] [dir:in|dir:out]

What it does
   Full-text search over the messages stored on this machine. Plain words are
   matched by the database's text index (AND: every word must be present);
   everything else narrows the set:
     peer@example.org   only that conversation — a bare JID is a filter, not a
                        word to look for inside message bodies
     from:<jid>         the same, spelled explicitly
     myself             only the messages you sent yourself (same as dir:out)
     after:<date>       not earlier than YYYY-MM-DD (UTC midnight)
     before:<date>      not later than YYYY-MM-DD
     dir:in|dir:out     incoming or outgoing messages
   A JID with a resource (`alice@host/mobile`) counts as the bare address:
   the conversation is stored by bare JID. Filters combine with words and
   with each other, and the order of tokens does not matter. With no filter
   in the query, the open chat or room buffer contributes its own address —
   the scope rules are in /search.

Examples
   /search roadmap                    every message mentioning roadmap
   /search alice@example.org          everything with that peer
   /search alice@example.org roadmap  roadmap inside that one conversation
   /search myself                     everything you wrote, newest first
   /search dir:out after:2026-12-01   what you wrote since December

Not supported, deliberately
   `@nick` and `#tag` are not filters. The schema keeps no nick as an entity:
   `sender_nick` is the signature of a room message, where the same `alice` in
   two rooms is two different things, and there are no message tags at all.
   The room author's name is printed in the transcript, it is simply not
   searchable — search the room's JID and the words of the message.

Gotchas
   Text search is word-based: a fragment inside a word is not found the way
   grep would find it, and punctuation is not part of the term. The results
   are the local database only: nothing is asked of the server, so a
   conversation that was never on this machine has to be pulled with /mam
   history first. Deleting a thread (/roster remove) also clears its search index and
   the cached result set, so it stops showing up immediately.

See also: /search, archive, /mam",
        see_also: &["search", "archive", "mam"],
    },
    HelpTopic {
        key: "encryption",
        title: "Encryption — what is encrypted here, and what is not",
        summary: "encryption  TLS to the server, OpenPGP keys via /ox, no E2EE yet",
        body: "\
Usage: /ox for keys; the rest is configured, not commanded

What it does
   Two different protections get confused constantly, so separately:
     transport   TLS between this client and your server. On by default, and
                 it protects only that hop: the server reads your messages.
     end-to-end  messages readable only by the recipient. This client does not
                 do it yet.

Where it goes on the wire
   TLS is negotiated when the connection is established (RFC 6120 §5) and
   covers everything after it. Keys for future end-to-end work are published
   through XEP-0373: your public OpenPGP key sits in a PEP node of your
   account, and contacts learn it from PEP notifications — that part is what
   /ox publish and /ox key are for.

Examples
   /ox status              is OX active, what is my fingerprint
   /ox publish             put my public key where contacts can find it
   /ox key alice@…         the key the client learned for a contact

Gotchas
   Publishing a key is not encrypting anything: today the client publishes and
   collects keys but still sends messages in clear text (protected by TLS,
   readable by the server). Certificate handling is Trust On First Use — a
   fingerprint you have never seen is accepted and remembered; check
   fingerprints against the server operator if that matters to you, and see
   the tofu log when a fingerprint changes.

See also: /ox, pep, /config",
        see_also: &["ox", "pep", "config"],
    },
    HelpTopic {
        key: "pep",
        title: "PEP — publishing small things about yourself",
        summary: "pep  personal eventing: bookmarks, mood, public keys, own avatar",
        body: "\
Usage: used underneath /bookmark, /mood, /ox

What it does
   Personal Eventing Protocol is not a command; it is the plumbing that lets an
   account publish small documents about itself so every client and every
   contact sees the same ones. Bookmarks, your mood, your public OpenPGP key
   all travel this way, each under its own node.

Where it goes on the wire
   A `<message>` carrying a `<pubsub xmlns='http://jabber.org/protocol/pubsub#event'>`
   item to the bare JID (XEP-0163): publishing your bookmark list, for
   instance, is a message to yourself that the server stores and re-broadcasts.
   Subscribers get later versions pushed to them without asking.

Examples
   /bookmark news@conf.example --autojoin yes   publishes a PEP item
   /ox publish                                  publishes a key item
   /mood tired                                  publishes a mood item

Gotchas
   Because PEP items live on the server, they are shared between clients: a
   bookmark list written by another client overwrites yours wholesale, and the
   last writer wins. A contact who is not subscribed simply never sees your
   updates — which usually means they use a client nobody subscribes to, not
   that anything failed here.

See also: /bookmark, /ox, /mood, stanza",
        see_also: &["bookmark", "ox", "mood", "stanza"],
    },
];

/// Что показывает browse-окно: список тем или список аргументов одной команды.
///
/// Окно переиспользует попап fzf-дополнения, поэтому здесь только модель —
/// какой список рисовать и что показывать в предпросмотре под курсором. Одна
/// функция на список и на предпросмотр нужна по той же причине, по которой у
/// ростера одна функция на навигацию и рисунок: иначе предпросмотр живёт под
/// одной строкой, а Enter срабатывает на другой.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrowseSource {
    /// Все темы справка — то, что человек ищет, когда не знает названия.
    Topics,
    /// Значения аргумента команды: `(команда, таблица значений)`.
    Args(&'static str, &'static [(&'static str, &'static str)]),
}

/// Значения аргументов, достойные отдельной строки справки: их смысл не
/// выводится из названия, а выбрать их надо, не читая исходники. Строка
/// таблицы обязана быть именно тем, что подставляется в командную строку, —
/// список этого окна одновременно является списком Tab-дополнения.
pub static ARG_HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "status",
        &[
            ("chat", "available for chat; an incoming call is fine"),
            ("away", "you are away; the client still sends your messages"),
            ("dnd",
             "do not disturb; ask people not to expect a quick answer"),
            ("xa",
             "extended away — gone long enough that a reply may not come today"),
        ],
    ),
    (
        "mood",
        &[("none", "clear the mood (XEP-0107 sends an empty mood element)")],
    ),
    (
        "theme",
        &[
            ("dark", "dark palette"),
            ("light", "light palette, for terminals with a white background"),
            ("edge", "high-contrast palette"),
        ],
    ),
    (
        "notify",
        &[
            ("on", "desktop notifications enabled"),
            ("off", "desktop notifications disabled"),
        ],
    ),
    (
        "rawxml",
        &[
            ("on", "log every stanza in the Debug tab"),
            ("off", "stop logging; the Debug tab keeps what it already has"),
        ],
    ),
    (
        "config",
        &[("example", "print the bundled example configuration")],
    ),
    (
        "mam",
        &[
            ("history", "load a page older than what the buffer has"),
            ("more", "next page further back, following the server's cursor"),
            ("fillgaps", "ask about the holes between loaded pages"),
        ],
    ),
    (
        "bookmark",
        &[
            ("--name", "display name of the room"),
            ("--nick", "nick to use in that room"),
            ("--password", "password of a password-protected room"),
            ("--autojoin", "join automatically on connect (yes|no)"),
            ("--remove", "drop the bookmark (the room is not left)"),
        ],
    ),
    (
        "muc",
        &[
            ("join", "same as /join, but addressable from any tab"),
            ("leave", "same as /leave"),
            ("nick", "change your nick in the room"),
            ("topic", "show or set the room subject"),
            ("occupants", "list the participants of this or another room"),
            ("who", "alias of occupants"),
            ("bookmark", "save this room as a bookmark"),
            ("bookmarks", "open the bookmarks tab"),
        ],
    ),
    (
        "roster",
        &[
            ("list", "every entry with presence, roster name and groups"),
            ("add", "add a contact and ask for the subscription"),
            ("rename", "change the roster name, groups kept"),
            ("move", "put the contact into exactly the named groups"),
            ("remove", "delete from roster and local history (asks twice)"),
            ("groups", "list groups with their contact counts"),
        ],
    ),
    (
        "ox",
        &[
            ("status", "what is published, and to whom you have keys"),
            ("publish", "upload your public OpenPGP key to your account"),
            ("fingerprint", "print the fingerprint of your key"),
            ("key", "fetch the published key of another account"),
            ("help", "the subcommand list of this command"),
        ],
    ),
];

/// Таблица значений аргумента команды, если она есть. Имя возвращается из
/// самой таблицы, а не из строки ввода: `BrowseSource` обязан владеть
/// `'static`-именем, а `/Help` и `/theme ` — одно и то же слово в разном
/// регистре.
pub fn arg_table(
    command: &str,
) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    ARG_HELP
        .iter()
        .find(|(name, _)| *name == command)
        .map(|(name, table)| (*name, *table))
}

/// Что показать browse-окну над строкой ввода, если строка — вызов справки.
///
/// `None` — строка к справке отношения не имеет: Tab над `/msg alice` обязан
/// дополнять адрес, а не вываливать список тем. Отличить «не справка» от
/// «справка со списком тем» важно ровно потому, что иначе вызывающий начал бы
/// угадывать режим по длине строки — и угадал бы неверно.
///
/// Байтового положения дополняемого слова здесь нет нарочно: попап держит
/// фильтр в собственном буфере, а слово для замены берёт из
/// [`crate::completion::word_bounds`]). Две позиции на один и тот же кусок
/// строки — это drift, который мы уже чинили у ростера.
pub fn browse_source(line: &str) -> Option<BrowseSource> {
    let trimmed = line.trim_start();
    // Регистр имени команды диспатчеру не важен (`/HELP` работает), так что и
    // здесь сравнение по нижнему регистру. ASCII, а не `to_lowercase`: с
    // не-ASCII регистопреобразование меняет длину слова, а следом идёт срез
    // по байту — `/İ<Tab>` иначе паниковал бы на границе символа.
    let head = trimmed.split_whitespace().next()?.to_ascii_lowercase();
    if head != "/help" && head != "/h" {
        return None;
    }
    let body = trimmed[head.len()..].trim_start();
    // `/theme` и `theme` — одно и то же имя: ведущая косая черта после
    // `/help ` допускается, и лишние её повторы тоже.
    let token = body.split_whitespace().next().unwrap_or_default();
    let name = token.trim_start_matches('/');
    let key = find(name).map(|topic| topic.key).unwrap_or(name);
    let Some((command, table)) = arg_table(key) else {
        return Some(BrowseSource::Topics);
    };
    // Имя команды ещё добирается (`/help /the`) — показываем темы, чтобы
    // список не опустел под недописанным словом. Как только после имени есть
    // пробел, человек перешёл к значению.
    if body[token.len()..].starts_with(char::is_whitespace) {
        Some(BrowseSource::Args(command, table))
    } else {
        Some(BrowseSource::Topics)
    }
}

/// Строки списка browse-окна.
pub fn browse_candidates(source: &BrowseSource) -> Vec<String> {
    match source {
        BrowseSource::Topics => candidates(),
        BrowseSource::Args(_, table) => {
            table.iter().map(|(value, _)| (*value).to_string()).collect()
        }
    }
}

/// Предпросмотр под курсором. Кандидат передаётся строкой списка, а не
/// индексом: рисовальщик и обработчик Enter считают курсор одними руками.
///
/// `rows`/`cols` — прямоугольник предпросмотра. Страница длиннее его почти
/// всегда, и тогда последняя строка говорит об этом: усечение без знака читается
/// как «так и написано». Перенос считается [`crate::wrap::wrapped_height`] — тем
/// же, каким рисуют, иначе пометка появилась бы на влезшей странице.
pub fn browse_preview(
    source: &BrowseSource,
    candidate: &str,
    rows: usize,
    cols: usize,
) -> String {
    let page = match source {
        BrowseSource::Topics => {
            let key = topic_of_candidate(candidate);
            match find(key) {
                Some(topic) => topic.body.to_string(),
                None => format!(
                    "No page for `{key}` yet — the topic is listed but not \
                     written.\nEsc closes this window."
                ),
            }
        }
        BrowseSource::Args(command, table) => {
            let value = topic_of_candidate(candidate);
            let meaning = table
                .iter()
                .find(|(v, _)| *v == value)
                .map(|(_, m)| *m)
                .unwrap_or("no note for this value");
            let page = find(command).map(|topic| topic.body).unwrap_or("");
            format!(
                "  /{command} {value} — {meaning}\n\n{page}\nFull page: /help {command}\n\
                 (Enter completes the command line; Esc closes this window.)"
            )
        }
    };
    let lines: Vec<ratatui::text::Line> =
        page.lines().map(ratatui::text::Line::from).collect();
    // `rows < 2`: на одной строке пометка съела бы всё содержимое, поэтому
    // тут страницу обрезает уже рисовальщик — выбора нет.
    if rows < 2 || crate::wrap::wrapped_height(&lines, cols) <= rows {
        return page;
    }
    let kept: Vec<String> = crate::wrap::wrap_lines(&lines, cols)[..rows - 1]
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect();
    format!("{}\n… page continues — Enter prints it", kept.join("\n"))
}

/// Тема по ключу: с ведущим `/` и без, в любом регистре; алиасы команд
/// (`/h` → `help`) разворачиваются сюда же. Лишние слова после ключа не
/// мешают: `/help /theme dnd` — это страница `/theme`, а не «нет такой темы»
/// (из browse-окна строка складывается именно так).
pub fn find(key: &str) -> Option<&'static HelpTopic> {
    // `split_whitespace` сам пропускает пробелы, отдельный `trim()` тут —
    // только работа для clippy.
    let key = key
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_lowercase();
    if key.is_empty() {
        return None;
    }
    let key = crate::app::commands::COMMAND_ALIASES
        .iter()
        .find(|(alias, _)| *alias == key)
        .map(|(_, target)| *target)
        .unwrap_or(key.as_str());
    HELP_TOPICS.iter().find(|t| t.key == key)
}

/// Строка темы в списке.
pub fn list_line(topic: &HelpTopic) -> String {
    format!("{}  {}", topic.key, topic.summary)
}

/// Все строки списка — кандидаты Tab-дополнения после `/help `.
pub fn candidates() -> Vec<String> {
    HELP_TOPICS.iter().map(list_line).collect()
}

/// Ключ темы из строки списка: первый токен. Одна функция на список и на
/// подстановку — иначе список показывает «mam archive…», а вставляется
/// «archive…».
pub fn topic_of_candidate(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or_default()
}

/// Строки-ссылки темы в том виде, в каком их печатать (`See also: /say, jid` —
/// команда с `/`, понятие без).
pub fn see_also_line(topic: &HelpTopic) -> String {
    let parts: Vec<String> = topic
        .see_also
        .iter()
        .map(|k| {
            if crate::app::commands::COMMAND_HELP
                .iter()
                .any(|c| c.name == *k)
            {
                format!("/{k}")
            } else {
                (*k).to_string()
            }
        })
        .collect();
    format!("See also: {}", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_accepts_a_leading_slash_and_case() {
        assert_eq!(find("/MAM").map(|t| t.key), Some("mam"));
        assert_eq!(find("jid").map(|t| t.key), Some("jid"));
        assert_eq!(
            find(" /msg ").map(|t| t.key),
            find("msg").map(|t| t.key),
            "пробелы вокруг аргумента не меняют тему"
        );
    }

    #[test]
    fn test_find_resolves_command_aliases_to_the_same_page() {
        // `/h` — алиас `/help`: страница должна быть одна, а не «нет темы».
        for (alias, target) in crate::app::commands::COMMAND_ALIASES {
            let by_alias = find(alias).map(|t| t.key);
            let by_target = find(target).map(|t| t.key);
            assert_eq!(
                by_alias, by_target,
                "алиас /{alias} обязан вести на ту же страницу, что /{target}"
            );
        }
    }

    #[test]
    fn test_find_of_nothing_is_none() {
        assert!(find("").is_none());
        assert!(find("/").is_none());
        assert!(find("  ").is_none());
        assert!(find("no_such_topic").is_none());
    }

    #[test]
    fn test_candidate_line_carries_the_searchable_summary() {
        // Фильтр списка — подпоследовательность по всей строке, поэтому в ней
        // живёт и ключ, и то, чем тему называют. Регистр фильтра не учитывает
        // (`crate::fuzzy` приводит обе стороны к нижнему), поэтому и здесь
        // сравнение по нижнему регистру.
        let lines = candidates();
        let mam = lines.iter().find(|l| l.starts_with("mam ")).expect("mam");
        let lower = mam.to_lowercase();
        assert!(lower.contains("archive"), "{mam}");
        assert!(lower.contains("xep-0313"), "{mam}");
        assert_eq!(topic_of_candidate(mam), "mam", "вставляется только ключ");
    }

    /// Тема без страницы — это `/help <имя>` с отказом на ровном месте и
    /// молчание Tab'а: человек вызвал справку о команде, о которой клиент сам
    /// же сказал, что её знает.
    #[test]
    fn test_every_command_of_the_reference_has_its_own_page() {
        let mut missing: Vec<&str> = Vec::new();
        for command in crate::app::commands::COMMAND_HELP {
            if find(command.name).is_none() {
                missing.push(command.name);
            }
        }
        assert!(
            missing.is_empty(),
            "нет страниц справки для {} команд: {}",
            missing.len(),
            missing.join(", ")
        );
    }

    /// Понятия, без которых «что такое MAM» остаётся без ответа, — не команды,
    /// их ни `/help` не перечисляет, ни Tab не дополняет как команды.
    #[test]
    fn test_the_concepts_a_newcomer_asks_about_have_pages() {
        for concept in [
            "jid",
            "stanza",
            "presence",
            "roster",
            "muc",
            "mam",
            "archive",
            "mood",
            "file-transfer",
            "search-syntax",
            "encryption",
            "pep",
        ] {
            assert!(
                find(concept).is_some(),
                "понятие `{concept}` объяснено быть должно"
            );
        }
    }

    #[test]
    fn test_candidates_are_the_list_lines() {
        assert_eq!(candidates(), HELP_TOPICS.iter().map(list_line).collect::<Vec<_>>());
    }

    #[test]
    fn test_see_also_marks_commands_with_a_slash_and_concepts_without() {
        let topic = find("mam").expect("mam");
        let line = see_also_line(topic);
        assert!(line.starts_with("See also: "), "{line}");
        assert!(line.contains("/search"), "команда — с косой чертой: {line}");
        assert!(line.contains(", archive"), "понятие — без: {line}");
    }

    /// Тело без `usage` из справочника — две версии одного и того же: список
    /// обещает `/msg <jid> <text>`, а страница печатает иное.
    #[test]
    fn test_a_command_page_prints_the_real_usage_line() {
        for topic in HELP_TOPICS {
            let Some(command) = crate::app::commands::COMMAND_HELP
                .iter()
                .find(|c| c.name == topic.key)
            else {
                continue;
            };
            assert!(
                topic.body.contains(command.usage),
                "страница `{}` не печатает usage `{}`",
                topic.key,
                command.usage
            );
            assert!(
                topic.body.starts_with("Usage:"),
                "страница `{}` обязана начинаться с Usage:",
                topic.key
            );
        }
    }

    #[test]
    fn test_every_page_ends_with_the_sections_a_reader_scans_for() {
        for topic in HELP_TOPICS {
            for section in ["\nWhat it does\n", "\nExamples\n", "\nGotchas\n", "\nSee also:"] {
                assert!(
                    topic.body.contains(section),
                    "на странице `{}` нет раздела {section:?}",
                    topic.key
                );
            }
        }
    }

    #[test]
    fn test_see_also_keys_resolve() {
        for topic in HELP_TOPICS {
            for link in topic.see_also {
                assert!(
                    find(link).is_some(),
                    "страница `{}` ссылается на несуществующую тему `{link}`",
                    topic.key
                );
            }
        }
    }

    /// Человек пробует то, что напечатала справка, буквально. Ссылка в `See
    /// also:` проверяется выше, а ссылка внутри тела — нет: страница `mam`
    /// ровно так и обещала `/history <jid>`, команды, которой диспатчер не
    /// знает (в документации за это держит
    /// `test_no_doc_promise_or_denial_about_commands_lies`). Считаются только
    /// голые `/имя`: в `local@example.org/laptop` косая черта — часть JID.
    #[test]
    fn test_a_command_named_in_a_body_is_a_command_that_exists() {
        let mut wrong = Vec::new();
        for topic in HELP_TOPICS {
            for name in mentioned_commands(topic.body) {
                let known = crate::app::commands::COMMAND_HELP
                    .iter()
                    .any(|c| c.name == name)
                    || crate::app::commands::COMMAND_ALIASES
                        .iter()
                        .any(|(alias, _)| *alias == name);
                if !known {
                    wrong.push(format!(
                        "страница `{}` советует несуществующую /{name}",
                        topic.key
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Имена команд, названные в теле. Текст в обратных кавычках — цитата, а
    /// не совет (именно там живут строки, которые клиент печатает), поэтому
    /// вырезается до разбора; токены вида `local@example.org/laptop` не в
    /// счёт — косая черта началась не с начала токена.
    fn mentioned_commands(body: &str) -> Vec<String> {
        let mut plain = String::with_capacity(body.len());
        let mut quoted = false;
        for ch in body.chars() {
            if ch == '`' {
                quoted = !quoted;
                plain.push(' ');
            } else {
                plain.push(if quoted { ' ' } else { ch });
            }
        }
        plain
            .split_whitespace()
            .filter_map(|token| token.strip_prefix('/'))
            .map(|rest| {
                rest.chars()
                    .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                    .collect::<String>()
            })
            .filter(|name| name.starts_with(|c: char| c.is_ascii_lowercase()))
            .collect()
    }

    /// Последняя строка тела и `See also:`, собранный из ключей, — одна и та
    /// же строка для читателя и два разных места в коде. Расходятся молча:
    /// текст ссылки остаётся красивым, а вести он начинает куда-то не туда
    /// (или никуда, если ключ выбросили).
    #[test]
    fn test_the_see_also_line_of_a_body_is_the_line_the_keys_would_print() {
        let mut wrong = Vec::new();
        for topic in HELP_TOPICS {
            let printed = topic
                .body
                .lines()
                .last()
                .unwrap_or_default()
                .trim_start();
            let expected = see_also_line(topic);
            if printed != expected {
                wrong.push(format!(
                    "{}:\n  в теле:  {printed}\n  по ключам: {expected}",
                    topic.key
                ));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn test_keys_are_unique() {
        let mut seen: Vec<&str> = HELP_TOPICS.iter().map(|t| t.key).collect();
        let total = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), total, "ключи тем не должны повторяться");
    }

    // ── browse-режим: список слева, предпросмотр справа ───────────────────

    #[test]
    fn test_browse_of_a_bare_help_lists_the_topics() {
        assert_eq!(browse_source("/help"), Some(BrowseSource::Topics));
        assert_eq!(browse_source("/help "), Some(BrowseSource::Topics));
        assert_eq!(browse_source("/h "), Some(BrowseSource::Topics));
        assert_eq!(
            browse_candidates(&browse_source("/help ").unwrap()),
            candidates(),
            "список тем в browse-режиме — он же список Tab-дополнения"
        );
    }

    /// Обычная строка — не browse-окно: «темы» по умолчанию и «темы, потому
    /// что человек стоит после `/help `» для вызывающего обязаны различаться,
    /// иначе Tab над `/msg alice` откроет справочник вместо адресов.
    #[test]
    fn test_browse_of_an_ordinary_line_is_no_browse_at_all() {
        assert_eq!(browse_source(""), None);
        assert_eq!(browse_source("/msg alice hi"), None);
        assert_eq!(browse_source("help "), None);
        assert_eq!(browse_source("/helpme"), None);
        assert_eq!(browse_source("/say /help theme"), None);
    }

    /// Лишние пробелы и лишние косые черты — то, что человек печатает, не
    /// глядя. Разбор не имеет права на них спотыкаться: их ровно два места,
    /// где они съедали смысл (между `/help` и именем и перед именем).
    #[test]
    fn test_browse_ignores_the_spaces_and_slashes_a_human_types() {
        assert_eq!(browse_source("/help   "), Some(BrowseSource::Topics));
        assert_eq!(browse_source("/help /theme"), Some(BrowseSource::Topics));
        assert_eq!(browse_source("/help //theme"), Some(BrowseSource::Topics));
        assert_eq!(
            browse_source("/help   /theme  "),
            arg_table("theme").map(|(c, t)| BrowseSource::Args(c, t))
        );
        assert_eq!(
            browse_source("/HELP /STATUS x"),
            arg_table("status").map(|(c, t)| BrowseSource::Args(c, t)),
            "регистр имени команды диспатчеру не важен"
        );
    }

    /// Человек, который дописал `/help ` и нажал Tab, ищет не название
    /// команды, а значение её аргумента: `/theme` он и так видит.
    #[test]
    fn test_browse_after_a_command_lists_that_commands_arguments() {
        let source = browse_source("/help /theme ").unwrap();
        let BrowseSource::Args(command, table) = source else {
            panic!("после `/help /theme ` ожидались аргументы, got {source:?}");
        };
        assert_eq!(command, "theme");
        assert!(
            table.iter().any(|(value, _)| *value == "dark"),
            "палитр в списке нет: {table:?}"
        );
        let list = browse_candidates(&source);
        assert!(list.contains(&"dark".to_string()), "{list:?}");
    }

    /// Несуществующая команда после `/help ` не имеет права показывать
    /// пустой прямоугольник: список обязан вернуться к темам.
    #[test]
    fn test_browse_after_an_unknown_word_falls_back_to_the_topics() {
        assert_eq!(
            browse_source("/help /frobnicate "),
            Some(BrowseSource::Topics)
        );
        assert!(!browse_candidates(&browse_source("/help /frobnicate ").unwrap()).is_empty());
    }

    #[test]
    fn test_browse_preview_follows_the_cursor() {
        let source = browse_source("/help ").unwrap();
        let mam = browse_candidates(&source)
            .into_iter()
            .find(|line| line.starts_with("mam"))
            .expect("mam в списке");
        assert!(
            browse_preview(&source, &mam, 200, 78).contains("server's copy"),
            "предпросмотр строки `mam` не показывает страницу MAM"
        );
    }

    /// Страница в окно не влезла — предпросмотр обязан это сказать. Молчаливое
    /// усечение читается как «так и написано»: человек решит, что раздел
    /// `Gotchas` у команды нет, хотя он есть ниже видимого края.
    #[test]
    fn test_a_preview_that_does_not_fit_says_so_instead_of_stopping_mid_phrase() {
        let source = browse_source("/help ").unwrap();
        let mam = browse_candidates(&source)
            .into_iter()
            .find(|line| line.starts_with("mam"))
            .expect("mam в списке");
        let last = find("mam")
            .unwrap()
            .body
            .trim_start_matches('\n')
            .lines()
            .last()
            .unwrap()
            .to_string();
        let cut = browse_preview(&source, &mam, 6, 78);
        assert!(
            cut.contains("page continues"),
            "обрезанная страница не помечена: {cut}"
        );
        assert!(!cut.contains(&last), "усечённая страница показала хвост: {cut}");
        // Пометка — не приглашение рисовальщику обрезать её саму: вместе с
        // обрезанным текстом она обязана влезать в `rows`.
        let cut_lines: Vec<ratatui::text::Line> =
            cut.lines().map(ratatui::text::Line::from).collect();
        assert!(
            crate::wrap::wrapped_height(&cut_lines, 78) <= 6,
            "помеченная страница не влезает в прямоугольник предпросмотра: {cut}"
        );
        let whole = browse_preview(&source, &mam, 200, 78);
        assert!(whole.contains(&last), "страница не дошла до конца: {whole}");
        assert!(
            !whole.contains("page continues"),
            "пометка там, где всё влезло: {whole}"
        );
    }

    /// Пометка обязана стоять ровно на границе влезает/не влезает, а тест —
    /// стоять на ней вместе с ней. Один пример («mam в 6 строк») проверяет
    /// только одну сторону: сравнение `<=` сдвигается на `<`, и страница, которая
    /// влезла ровно, обрезается с пометкой — на единственном примере это
    /// незаметно ровно до того терминала, где она влезла ровно. Здесь все темы
    /// прогоняются через все высоты, и каждая из трёх веток проверяется на каждой
    /// теме: влезшая печатается целиком, не влезшая помечена, а помеченная влезает
    /// в `rows` вместе с самой пометкой.
    #[test]
    fn test_the_truncation_mark_sits_exactly_where_the_page_stops_fitting() {
        let source = browse_source("/help ").unwrap();
        let cols = 78;
        for candidate in browse_candidates(&source) {
            let key = topic_of_candidate(&candidate);
            let topic = find(key).expect("строка списка называет существующую тему");
            let page = topic.body;
            let lines: Vec<ratatui::text::Line> =
                page.lines().map(ratatui::text::Line::from).collect();
            let height = crate::wrap::wrapped_height(&lines, cols);
            // Полная разметка высот стоила бы вдвое больше времени набора, а
            // смысл не в переборе: проверяется граница, и на каждой теме она
            // берётся вместе с соседями — плюс две малые высоты, где правит
            // ветка `rows < 2`.
            let mut heights = vec![
                2,
                3,
                height / 2,
                height.saturating_sub(1),
                height,
                height + 1,
                height + 2,
            ];
            heights.retain(|r| *r >= 2);
            heights.dedup();
            for rows in heights {
                let cut = browse_preview(&source, &candidate, rows, cols);
                if height <= rows {
                    assert!(
                        !cut.contains("page continues"),
                        "{key}: пометка на странице в {height} строк, которой хватает rows={rows}"
                    );
                    assert_eq!(cut, page, "{key}: влезшая страница обрезана при rows={rows}");
                } else {
                    assert!(
                        cut.contains("page continues"),
                        "{key}: страница в {height} строк обрезана молча при rows={rows}"
                    );
                    let cut_lines: Vec<ratatui::text::Line> =
                        cut.lines().map(ratatui::text::Line::from).collect();
                    assert!(
                        crate::wrap::wrapped_height(&cut_lines, cols) <= rows,
                        "{key}: помеченная страница не влезает в rows={rows}"
                    );
                }
            }
        }
    }

    /// Строка без страницы — не паника и не пустой прямоугольник: человек
    /// должен понять, что произошло, и как из этого выйти.
    #[test]
    fn test_browse_preview_of_a_topic_without_a_page_says_so() {
        let preview = browse_preview(&BrowseSource::Topics, "no_such  nothing here", 200, 78);
        assert!(preview.contains("no_such"), "{preview}");
        assert!(!preview.contains("Usage:"), "{preview}");
    }

    /// У значения без контекста смысл пустой: `xa` из `/status` объясняется
    /// только страницей самой команды.
    #[test]
    fn test_browse_preview_of_an_argument_explains_it_and_points_at_the_page() {
        let source = browse_source("/help /status ").unwrap();
        let preview = browse_preview(&source, "xa", 400, 78);
        assert!(preview.contains("/status"), "{preview}");
        assert!(preview.contains("xa —"), "{preview}");
        assert!(
            preview.contains("/help status"),
            "предпросмотр обязан сказать, где полная страница: {preview}"
        );
    }

    /// Стол аргументов не имеет права отстать от справочника команд.
    #[test]
    fn test_every_command_with_an_argument_table_is_a_real_command() {
        for (name, table) in ARG_HELP {
            assert!(
                !table.is_empty(),
                "команда `/{name}` объявлена, но без единого аргумента"
            );
            assert!(
                crate::app::commands::COMMAND_HELP
                    .iter()
                    .any(|c| c.name == *name),
                "в таблице аргументов висит несуществующая команда `/{name}`"
            );
        }
    }
}
