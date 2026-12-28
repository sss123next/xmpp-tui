> 语言:**简体中文** | [Русский](DEVELOPMENT.md)

# TDD 工作流

本项目以 **测试驱动开发**(TDD)模式推进。
没有测试覆盖的新代码一律不收。

---

## 1. 循环(Red — Green — Refactor)

| 步骤 | 动作 | 检查 |
|-----|----------|----------|
| 🔴 **Red** | 为新功能写测试 | `cargo test` — 测试**失败**(新的或既有的) |
| 🟢 **Green** | 写最小代码让测试通过 | `cargo test` — **全部**测试通过 |
| 🔄 **Refactor** | 不改变行为地改进代码 | `cargo test` — 全绿;`cargo clippy` — 无新警告 |

每个原子变更都重复这个循环。

---

## 2. 规则

### 2.1. 测试

- **单元测试** — 与代码同文件,放在 `#[cfg(test)] mod tests` 里。
- **集成测试** — 在 crate 级的 `tests/` 目录(适用于需要多个模块的
  端到端场景)。*仓库里**没有** `tests/` 目录:全部 1997 个测试都是模块内
  测试(lib 里 1974 个 + `main.rs` 里 23 个;2026-12-28 快照,按
  `cargo test` 的汇总行统计——怎样统计才不会说谎,见
  [docs/testing.zh-CN.md](docs/testing.zh-CN.md))。该规则依然是被允许的,
  只是没有被用上。*
- **一个测试一个断言** — 名称说明在验证什么:
  `test_handle_message_empty_body`、
  `test_a_failing_password_command_reports_the_exit_status`。
- **禁止 `#[ignore]`** — 失败的测试要么当场修好,要么任务明确地延后。
  长测试(超时 >1 秒)进单独的 `slow` 模块并在注释里写明原因。唯一的
  例外是四个耗时测量(`bench_*`、`cpu_sim_*`),它们是有意识地
  `#[ignore]`;清单和缘由见 [docs/testing.zh-CN.md](docs/testing.zh-CN.md)。

### 2.2. 覆盖率

- 每个 `pub fn` 都应有单元测试覆盖(例外:平凡的委托方法)。
- 每个 `pub enum` — 每个有意义的状态都要有测试。
- 错误与边界条件 — 单独成测(空输入、非法 JID、文件缺失、timeout)。
- UI 组件 — 通过 `ratatui::backend::TestBackend` 做 golden 测试:
  只检查终端缓冲里的关键行,不比对全部输出。

### 2.3. 运行

```bash
# 整个 crate
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test

# 按测试名过滤(区分大小写)
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test test_secret_ref_parse_builtin

# 某个模块的全部测试
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test -- config

# 只编译不跑测试(快速检查)
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo check
```

- `src/main.rs` 就是 `xmpp-tui` 二进制,是独立的测试 target:带 `--lib`
  的运行**完全看不到**它的测试(按名字过滤只会显示「N filtered
  out」,一条新验证都没有)。要么不带 `--lib`,要么 `--bin xmpp-tui`。
- TDD 循环不以 `cargo test` 变绿收尾:协议层行为要靠活的仿真台跑一遍
  (真实服务器、脚本化对端、tmux 驱动)才算数。运行方式与统计口径 —
  [docs/testing.zh-CN.md](docs/testing.zh-CN.md),仿真台内部 —
  [research/sim/README.md](research/sim/README.md)(俄文原文)。

> **环境:** 系统使用 Nix,`/home` 以 `noexec` 挂载
> (所以脚本要通过 `bash script.sh` 运行,不能直接执行)。
> 所有命令都默认在 `nix develop` 内执行。
>
> **更正(2026-12-09):** 仓库里**没有** `.cargo/` 目录 —
> `CARGO_TARGET_DIR=/tmp/xmpp-tui-target` 没有任何地方「配置过」,必须显式
> 传入;否则构建会爬进 `noexec` 分区上的 `/home/.../target` 并撞上权限:
>
> ```bash
> CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test
> ```
>
> 这个路径已经是预热过的(debug 产物在
> `/tmp/xmpp-tui-target/debug`),没有理由绕开它。

### 2.4. Lint

```bash
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo clippy --all-targets   # 所有目标(lib + test)
```

代码提交前最好没有新的 clippy 警告。
M0-M1 期间的例外:允许存在关于未使用配置字段的警告
(`unused: #[allow(dead_code)]`),它们会在后续迭代用上——每条都要带
`// TODO: used in M1+` 注释。

> **2026-12-09 的实际状态(在清理编译器警告之后;清理之前的一轮改动涉及
> 密钥、日志与信号,`account.network`/`resource`/`log_muc`、主题/presence/标签栏、
> 搜索路由。)**
>
> - `cargo check --all-targets`:**零**警告。原先 11(→10 →0)的背景噪音
>   是靠删除死代码清掉的,不是 `#[allow]` 遮羞:删掉了测试模块 `control.rs`
>   里未使用的 `use`、`buffer.rs` 测试里多余的 `mut` 和死变量 `let active2`、
>   `tab_bar`(`tui.rs`)里未使用的 `input_offset`/`status_offset`——layout 用
>   `chunks[main_offset + 1]` 和 `[+ 2]` 输出它们,元组里养着的常量没人读过、
>   `xmpp.rs` 里 `ClientDependencies` 的 `ox_manager` 多余的 `mut`。这一类中唯一
>   有意识的 `#[allow(dead_code)]` 是 `EnvGuard` 的保险字段
>   (`src/lib.rs`):RAII 守卫把 `MutexGuard` 持到 `Drop`,字段值**设计上**
>   就不被读取,编译器判定它「死」是对的;旁边的注释固定了这一点。
> - `cargo clippy --all-targets`:**2** 条警告,lib 和测试构建里是同样两条。
>   背景曾为 21/29 → 18/18(清掉 `use`/`mut`)→ 2。剩下的恰好是两行
>   改不掉的:`handle_event` 的 `too_many_arguments`(9/7;第九个参数是
>   MUC 检测带来的 `joined_rooms`;要用上下文结构体取代参数列表)和
>   `XmppEvent` 的 `large_enum_variant`(给大 variant 装箱会波及整个文件的
>   每个 match)。机械性的问题(16 条)已就地清除:`completion.rs` 里用分隔符
>   数组上的 `rfind` 和 `strip_prefix`、`OxConfig` 用 `derive(Default)` 替代手写
>   `impl`、`BufferManager` 加 `Default` + `is_empty`(带测试)、`handle_tab` 里
>   用 `if let Some(state) = &mut self.tab_state` 取代三次 `as_ref().unwrap()`、
>   右键两个 arm 里用 guard 取代嵌套 `if`、`openpgp.rs` 里用 `rng` 取代
>   `&mut rng` 和多余的 `.into()`。
>   顺带暴露的不是 lint 而是文档缺陷:「XMPP 连接主循环」文档块贴在了
>   `static PING_COUNTER` 头上,于是它描述的是计数器,而 `run` 本身没有文档。
>   计数器声明挪到了上面——`xmpp.rs:508` 这类引用没有移动(等量对调)。
>   `run_tui` 的 `too_many_arguments`(曾有 9 个参数)已不存在:
>   UI 设置现在打包成一个 `UiConfig` 传入。旁边有个新候选:`store_message`
>   恰好卡在 7 参数的限额上——第八个参数(比如给 MUC 的 `nick`)就会要求
>   `#[allow]`。
> - 关于「带 `// TODO: used in M1+` 的配置字段」的说明**不适用于当前
>   代码**:这类标记在 `src/` 里是零,`#[allow(dead_code)]` 只剩一个——挂在
>   `EnvGuard` 的守卫字段上(`src/lib.rs`):该字段把全局锁持到 `Drop`,按设计
>   无人读取。另外两个已于 2026-12-10 移除。挂在 `src/xmpp.rs` 测试辅助函数
>   `assert_send` 上的那个白白沉默着——同一个模块的两个测试都在调它。另一个在
>   同文件的 `fn resolve_password` 上:`secret.rs` 里规则的复制品,而客户端
>   并不调用它——连同它的五个测试一起删除,因为真实路径上的活规则没有任何
>   测试覆盖,复制品的测试制造了覆盖的假象,而且两份复制品都会把空输出当成
>   真密码放行(该缺陷在 `CLIENT.md` §4а 有分析)。
>
> 本节里的行号是文档里最易腐烂的一种:密钥改动把 `too_many_arguments`
> 从 397 挪到 470,MUC 改动又挪了 486;一个未使用的 `use` 在同一天里
> 走过 1279 → 1366 → 1546。有得选的话,引用函数名,别引用行号。
>
> **格式化。** 在本工作树里**禁止**运行 `cargo fmt`:没有 `rustfmt.toml`,
> 代码是手工排版的,`cargo fmt --check` 在整个 `src/` 报出 **290** 处差异。
> 曾有一次 `cargo fmt` 运行造成 14 个文件 +1528/−803 的 diff,被整体回滚。
> 如果最终决定还是要改格式——那必须是一次「只改格式」的独立提交,
> 里面不许有别的。

### 2.5. 项目特有事项

| 方面 | 规则 |
|--------|---------|
| **TLS backend** | 用 `ring`,不用 `aws_lc_rs`。`aws-lc-sys` 与 GCC 16.2 + `_FORTIFY_SOURCE` + `-O0` 不兼容。tokio-xmpp 在 Cargo.toml 里选 `ring` feature |
| **Runtime** | `tokio` **多线程**(`#[tokio::main(flavor = "multi_thread")]`,`src/main.rs`)。旧措辞「禁止多线程」已被实践推翻:TUI 主循环在 async 循环内直接转阻塞的 `crossterm::event::poll`/`read`,单线程 runtime 下这会把整个 XMPP I/O 连同 SM/ping 定时器一起卡死。历史:`b9ef073`(启动死在 `block_in_place` —「can call blocking only when running on the multi-threaded runtime」),随后 `46e22a4` 拆掉整座桥(`Secrets` 原生化 async,`block_in_place` 从代码中删除)。回归由 `test_dbus_store_works_on_current_thread_runtime`(`src/secret.rs`,`#[tokio::test(flavor = "current_thread")]`)封死。**不要把桥搭回去**:`CURRENT_RUN` 是 thread-local,嵌套 `block_on` 自带 runtime 会以同样方式崩,而 `zbus` 6 没有 blocking API |
| **通道** | XmppCommand/XmppEvent 用 `mpsc::unbounded_channel()`。测试里用 `try_recv()` 或 `timeout` |
| **Stanza** | `xmpp_parsers::stanza::Stanza` — 不在根模块,在小写的 `stanza` 子模块里。**不实现 `Clone`**:要转发同一颗 stanza 时(S5B 激活重试),在 `Iq::try_from` + `into` 之前克隆 `minidom::Element` |
| **Jid** | 用 `Jid::from(BareJid)`,不用已弃用的 `Jid::Bare`。`bound_jid` 是 `Event::Online` 里的字段 |
| **Message::bodies** | 键是空串 `""`,不是 `Lang::default()`(规避 E0283) |
| **Cell** | ratatui 0.30:方法 `.symbol()`,不是字段 `.char` |
| **TOML 反序列化** | 单值 enum 通过 `#[derive(Deserialize)] struct Wrapper { field: TlsPolicy }` 测,不要直接 `toml::from_str::<T>` |
| **Env-var 测试** | `cargo test` 在同一进程的多线程里并行跑 `#[test]`,而 `set_var`/`remove_var` 改的是全局环境。自 2026-12-09(`04b7019`,修 flakes)规则有两条:**1)** 串行化——测试第一行 `let _env = crate::EnvGuard::lock();`(`EnvGuard` 是 `src/lib.rs` 里的 `#[cfg(test)]` 结构,把全局 `Mutex<()>` 持到作用域结束,且不怕 poisoning);**2)** 手工保存/恢复变量值(`let saved = std::env::var(..).ok()` → 结尾 `set_var`/`remove_var`)。目前 8 个模块的 18 个测试装了 Guard(`config.rs`、`control.rs`、`history.rs`、`lib.rs`、`openpgp.rs`、`secret.rs`、`spell.rs`、`terminal.rs`);不带它的新 env 测试不会必挂,而是 N 次里复现一次。**首选方案还是根本不碰环境:** `main.rs` 的 `log_filter(explicit, rust_log)` 把变量值作为参数接受,所以它的五个测试(`test_log_filter_*`)不拿 `EnvGuard`、不与并行测试打架;2026-12-09 起 `xdg_dir_from`(取代 `xdg_dir`)和 `log_dir_in`(取代 `log_dir`)同理——XDG 规则用参数验证,环境纹丝不动 |

---

## 3. 任务的「DONE」定义

任务算完成,当且仅当:

1. **全部**测试通过:`cargo test`(lib + bin)
2. **没有**新的编译器警告:`cargo check`
3. **没有**新的 clippy 警告:`cargo clippy --all-targets`
4. 代码已提交,信息有意义
5. 新功能的测试写在代码之前或同时

> 2026-12-10 的切片(警告清理之后):第 1 条达成——`cargo test` 给出
> **504 + 12 passed, 0 failed**(那是当天的计数;同一天 `secret set`
> 子命令给 `main.rs` 加了五个测试——变成 `504 + 17`,最新快照在 §2.1)。
> 第 2 条按字面成立,而非「与上次相比」:`cargo check --all-targets` —
> **零**警告。第 3 条也按字面成立:**2** 条 clippy 警告,且都是结构性欠债,
> 不是新垃圾(`handle_event`、`large_enum_variant`);见 §2.4。
>
> 更早(同一次清理之前)第 2、3 条的执行口径是「形式上没达成,但不阻塞」——
> 10 条 rustc 警告和 21 条 clippy。它们都没能挡住最近几个里程碑的提交,
> 也就是说 DONE 定义那时是参考线,不是验收闸门。闸门被挪动的方式不是降低
> 标准,而是清掉背景噪音——如果再积满,诚实的做法照旧:清掉,而不是把
> 标准改成现实的样子。

---

## 4. 测试数据的组织

- 辅助函数与工厂函数 — 放在同一个 `#[cfg(test)] mod tests` 里,不 `pub`。
- 测试常量 — 就在模块测试里就地定义。
- 构造带默认字段的 `App` 用辅助函数 `make_app()`:
  ```rust
  fn make_app() -> App { App::new("test@example.org".into()) }
  ```
- 覆盖个别字段用结构体更新语法 `..make_app()`:
  ```rust
  let app = App { current_target: Some("buddy@example.org".into()), ..make_app() };
  ```
- 消息用辅助函数 `make_msg_event(body, from)`,构造带正确 JID 和正文的
  `XmppEvent::Message`。

---

## 5. 提交信息

格式自由但有结构(不强制 conventional commits 的严格 scope,但要求
标题与正文分离):

```
简短标题(≤72 字符)

正文:改了什么、为什么,不是怎么改。
每条另起一行,可以带列表符号。

Co-authored-by: Qwen-Coder <qwen-coder@alibabacloud.com>
```

示例(本仓库的提交信息用俄文书写,示例保留原文):
```
Тесты нового функционала (63), ring backend вместо aws_lc_rs

После переключения на ring (GCC 16.2.0 + glibc 2.44: aws-lc-sys
несовместим с _FORTIFY_SOURCE при -O0 -Werror) добавлено полное
тестовое покрытие базовой функциональности:

src/config.rs (20 тестов) — парсинг TOML, значения по умолчанию,
  config_path, load несуществующего файла
src/xmpp.rs (15 тестов) — resolve_password, default_jid, Debug/Send,
  spawn-каналы
src/tui.rs (28 тестов) — App state, сообщения, presence, команды,
  send_chat, now(), UI rendering через TestBackend

cargo test — 63 passed, 0 failed (lib + bin)

Co-authored-by: Qwen-Coder <qwen-coder@alibabacloud.com>
```

---

## 6. 代码规模限制

| 指标 | 限额 | 项目启动时 | 检查方式 |
|---------|-------|---------------|----------|
| **单个 `.rs` 最大行数** | ≤1500 | 774(tui.rs) | `wc -l src/*.rs` |
| **crate 最大行数** | ≤5000 | 1612 | `wc -l src/*.rs` |
| **单模块最大公开类型数** | ≤20 | 5-7 | `cargo doc --document-private-items` review |
| **嵌套深度(max indent)** | ≤6 层 | — | code review + clippy |

超限是重构信号:把模块拆出去,或把大文件切开。

> **2026-12-09 的实际指标。** 上表「项目启动时」一列是项目开局的快照,
> 与当前的树早已对不上,而「离限额还远」也不再成立:两项限额已被突破。
>
> | 指标 | 限额 | 实际 | 状态 |
> |---|---|---|---|
> | 单个 `.rs` 行数 | ≤1500 | **6553**(`src/tui.rs`),其次 **3685**(`src/xmpp.rs`) | 🔴 超限 4.37×,第二个文件 2.46× |
> | crate 行数 | ≤5000 | **18067**(`src/*.rs`,15 个模块) | 🔴 超限 3.61× |
> | 单模块公开类型数 | ≤20 | **12**(`config.rs`;曾是 14,直到把 `AuthConfig` 和 `SmConfig` 赶出 schema),其次 6(`tui.rs`、`omemo.rs`) | 🟢 在限内 |
> | 嵌套深度 | ≤6 | **13** 层(`handle_event`,`src/xmpp.rs`,按 4 空格折算 52 个空格) | 🔴 超限一倍 |
>
> 「还离限额很远」的说法不再成立:四项指标里三项已越线。限额**不因**被突破
> 而作废——它们作为技术债挂着,下一次重构有义务消掉它们,而不是把文档
> 改成代码的样子。按同一批指标早已成熟的切分方案:
> `tui.rs` → 输入/渲染/鼠标+菜单;`xmpp.rs` → 连接/接收/发送
> (它的 `too_many_arguments` 也是同一笔债,§2.4)。
>
> 同一笔债的单独一行:`src/xep_0384.rs` — 约 400 行无人调用(XEP-0384
> 未接入)。自 2026-12-22 起该模块也不再自管目录:`OmemoManager::open_for(jid)`
> 向 `paths::omemo_dir` 取目录(`<配置>/xmpp-tui/<jid>/omemo`),并且在
> `XDG_CONFIG_HOME` 和 `HOME` 都未设置时报错——旧的 `omemo_dir` 在空变量上
> 会基于当前目录构造路径。严格说这是一次 `#[allow(dead_code)]` 或 `git rm`
> 就能从 crate 里减掉 400 行,但 OMEMO 的去留有独立决定。

---

## 7. 里程碑次序

项目是一个 crate,工作按功能推进。这里的编号是**顺序号(阶段 1…5)**:
权威里程碑是 [`docs/design/CLIENT.zh-CN.md`](docs/design/CLIENT.zh-CN.md)
§9 的 `M0…M3`(README 里用的也是它们),而这里的阶段与它们并非一一对应。
对照见最后一列。

| 阶段 | 内容 | CLIENT.md §9 的里程碑 |
|---|---|---|
| **1** | 骨架:连接、TUI、配置、测试 | M0 |
| **2** | 协议内核:MAM、Stream Management、IQ 处理 | M1 |
| **3** | Secret Storage + D-Bus | §9 未单列(§4а,在 M1/M2 之内) |
| **4** | SQLite 历史 + FTS5 | M1 |
| **5** | OMEMO、MUC、最终 TUI | M2(MUC、标签栏)+ M3(OMEMO) |

当前处于**阶段 5**(逐行状态见下表);换成 CLIENT.md 的说法,是
M1 约 90 %、M2 约 75 %、M3 约 5 %。

每个里程碑内部走 TDD 循环(Red — Green — Refactor)。大型变更(新模块、
新依赖)必须经 todo_write 给出分步计划。

> **本节分歧的拆解(2026-12-09)。**
>
> **1. 编号不再打架。** 上面的列表曾用自己的 M0–M4 编号(`M2` = 密钥,
> `M3` = 历史),与 [`docs/design/CLIENT.md`](docs/design/CLIENT.md) §9 的
> M0–M3 冲突:「M3 是什么?」有两个答案。现在这里是阶段 1…5,权威是 §9。
>
> **2. 「M0(当前)」的标签过时了四个里程碑**,已随旧编号一并撤掉。按代码
> 现状,已走完成的有:
>
> | 列表条目 | 状态 |
> |---|---|
> | 阶段 1 — 骨架:连接、TUI、配置、测试 | ✅ |
> | 阶段 2 — MAM、Stream Management、IQ 处理 | ✅ MAM + RSM-`max` ✅,ping/receipts/chatstates/carbons ✅,IQ 处理有;经重启的 resume — 没有,而且不可达(`stream_state` 为空,`previd` 一步不出 `tokio-xmpp`),离线窗口改由从最后保存点起的 MAM 补档关闭 |
> | 阶段 3 — Secret Storage + D-Bus | ✅ `zbus` 6 + 内置 AES-GCM/Argon2id;CLIENT.md §4а 的两个缺陷已于 2026-12-09 关闭:`secrets.enc` 的 0644(`write_private` + `0600`,并修正已存在文件的权限)与首启主密码丢失(不再生成随机口令,不在它上面创建 `secrets.enc`;`BuiltinOpen::Uninitialized`,而显式 `store = "builtin"` 时是启动错误)。TUI 内提示输入主密码仍是计划 |
> | 阶段 4 — SQLite 历史 + FTS5 | ✅ `rusqlite` bundled,FTS5,WAL;按 XEP-0359 id 的去重于 2026-12-09 完成(`message_ids` + `insert_with_ids` + `migrate_dedup`) |
> | 阶段 5 — OMEMO、MUC、最终 TUI | 🟡 MUC 有(join/leave 从一开始就有;`/topic` — 仅自 2026-12-09:真正的 `<subject/>` XEP-0045;`/occupants` 自 2026-12-09 起打印成员的 `affiliation`/`role`/jid;房间缓冲区类型为 `Muc`),其余没有:OMEMO 未接入;hotlist 自 2026-12-20 有(`☰ Hotlist` 标签:每个有未读消息的缓冲区一行,按 `Enter`/点击该行进入对话);`/rawxml` — 同样自 2026-12-20(`⚙` 标签:反序列化回 XML 的入站 stanza,一行一颗);「最终 TUI」= 单文件 4886 行 |
