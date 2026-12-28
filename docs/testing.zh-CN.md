> 语言:**简体中文** | [Русский](testing.md)

# 测试

**概览:** 如何运行 xmpp-tui 的测试、有多少测试、如何统计测试与代码行数才
不会说谎,以及单元测试覆盖不了什么——活的仿真台。

写测试的规则(TDD 循环、「一个测试一个断言」、golden UI 测试、lint)在
[DEVELOPMENT.zh-CN.md](../DEVELOPMENT.zh-CN.md)。这里讲运行、统计与仿真。

## 运行

```bash
# 整个 crate:lib + 二进制。与 DEVELOPMENT.md 相同的 CARGO_TARGET_DIR:
# /home 以 noexec 挂载,默认路径会撞权限
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test

# 只跑 lib target(快,但看不到二进制的测试——见「统计」)
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test --lib

# 按测试名过滤(区分大小写)
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test test_secret_ref_parse_builtin
```

2026-12-28 快照:**1997 个测试,无服务器、无网络全绿** —
lib 里 1974 个(另有 4 个标 `#[ignore]`),`xmpp-tui` 二进制里 23 个。

## 有多少测试——以及怎样不吹牛

- **测试数只能取全部 target 的 `test result:` 汇总行之和。** `--lib`
  会悄无声息地少算 23 个二进制测试:它们不是「被过滤掉了」,而是在这个
  target 里根本不存在。用 `#[test]` 去 grep 两头都骗人:hygiene 测试把
  `#[test]` 和 `#[cfg(test)]` 就写在注释和 assert 文本里,计数器抓到的是
  散文而不是代码。
- 四个 `#[ignore]` 是性能测量,不是检查:
  `bench_ibb_block_cost`、`bench_разбор_выкладки_на_длинном_обходе`、
  `cpu_sim_idle_and_traffic`、`cpu_sim_лавина_архивных_строк`。
- **行数。** `src/` 总计:`find src -name '*.rs' | xargs wc -l` →
  100 912。测试代码由两个明显不同的部分相加:文件名含 `test` 的 14 个
  独立文件 — 35 496 行(`src/tests.rs`、`src/app_tests.rs`、
  `src/ui_tests.rs` …),加上生产文件里的内联块
  `#[cfg(test)] mod tests { … }` — 20 259 行。合计 55 755。
  两种朴素启发式都会说谎:从 `#[cfg(test)]` 标记数到文件末尾 — 会被
  mount 声明灌水(`lib.rs` 里的 `#[cfg(test)] mod app_tests;`,从它到文件
  结尾有上千行生产代码);只数按文件名匹配的 — 会漏掉全部内联模块。
  内联部分要用带括号配对的脚本统计,且脚本跳过 mount 行(无体的
  `mod x;`)——目标文件已在第一部分整体计入。
- **配置键的数量(README 里的「67」)由测试看守**:
  `test_the_documented_example_config_is_complete`(`src/config.rs`)从
  serde 里抽出 schema 字段名,与示例文件和 README 里的数字对账。数字只能
  随 schema 一起改——测试不允许说谎。

## 单元测试覆盖不到的:仿真台

单元测试验证逻辑,不验证协议:`OxManager` 自己给自己加密,永远发现不了
别人的实现解不开它的密文(П.31 正是这么撞上不兼容的——直到系统 gpg 扮演了
另一半)。真实路径是 `research/sim/` 仿真台:真实的 ejabberd(目标平台)和
Prosody(轻量交叉验证)、自建 CA 的 TLS、脚本化的对话方(`peer.py`,基于
slixmpp,`--mode openpgp` 时调用活的 gpg)、tmux 里的客户端(真正的 pty),
跑完的产物是屏幕截图、日志和裁决。

搭台、端口、账号和**服务器坑的完整清单**在
[research/sim/README.md](../research/sim/README.md)(俄文原文);那里也有从零
搭建的流程(根证书、两台服务器上的注册、为什么台的根目录扛不过 tmpfs)。
在已启动的台上跑现成场景:

```bash
S=/home/sss/git/.xmpp-srv   # SIM_ROOT,必须在磁盘上,不能是 tmpfs
SIM_ROOT=$S \
SIM_CLIENT_ENV="SSL_CERT_FILE=$S/tls/ca.pem RUST_LOG=info" \
SIM_SERVER_LOG=$S/prosody.out SIM_CLIENT_LOG=$S/run-x/client.log \
XMPP_TUI_BIN=/tmp/xmpp-tui-target/release/xmpp-tui \
  bash research/sim/drive.sh $S/sim-1.toml $S/run-x \
    research/sim/scenarios/p36-ox-keyring.txt
```

- **场景**是文本文件,一行一条指令:`key:` / `raw:` /
  `cmd:`(发给 TUI 的按键)、`say:`(经控制套接字)、`ctl:`(tmux 按键)、
  `pause:`、`cap:<名字>`(把屏幕存进 `pane-<名字>.txt`)、
  `wait-socket:` / `wait-line:`(不用瞎猜的等待)、`sh:`(造数据与观察)、
  `check:`(断言)。指令及其语义在 `research/sim/drive.sh` 的头部;
  `scenarios/` 里有 67 个场景,`pNN-` 编号与计划阶段对应。
- **裁决**是一行 `ВЕРДИКТ: шагов=N недождано=0
  внешних-шагов-с-ошибкой=0 OK`(裁决:步数=N 未等到=0
  外部步骤出错=0 OK);没等到的 `wait-line:` 会以大写打印
  (`НЕ ДОЖДАЛИСЬ:` 没等到)——用小写形式去 grep 失败的运行会一无所获。
- `sh:` 是观察:它的非零退出码**不会**弄糟裁决。断言不能这么写——
  那要用 `check:`。
- **驱动是单实例的:** tmux 会话、日志、历史数据库整台共用,并行运行会
  杀掉别人的面板、无声地毁掉产物。有锁在(`SIM_ALLOW_CONCURRENT=1`
  是有意识地解除);被取消的运行之后——`tmux -L xmps kill-server`
  并手动解除锁。
- 「场景 × 服务器」矩阵由 `matrix.sh` 汇总:裁决为 OK 但 MAM stanza 为零、
  MUC-presence 为零、自身测量全为零——那是对一次未遂连接的观察,矩阵会把
  该格单独标出。

## 运行时的坑(简版;详见台本 README)

- `tmux capture-pane` 只截屏幕(约 40 行),没有 scrollback:`check:` 的
  针脚必须来自输出的**行首**(比面板宽度长的行会折行截到画面外),而全局
  切片必须每个对话只出一个命中。
- 否定式检查(「日志里没有这个」)读的是**本次运行的切片**:日志是跨运行
  追加的,客户端的活日志是 `$LIVE`,`client.log` 的副本要等场景结束后才
  进产物。少了 `stat -c%s` 的切片,否定检查会永远显绿。
- FTS5 搜的是词,不是子串;fixture 的针脚要用整词、放行首。
- 「服务器未接受 stanza」这类否定用例要做成 `sh:` 的数据库计数器测量,
  而不是 `check:`:服务器升级会把完好客户端的绿色运行染红。
- 清理种子的场景要把旧 fixture 的残渣一并清掉
  (`OR body LIKE '%<标记>%'`),否则昨天的行会作为上下文爬进今天的否定断言。

## 另见

- [DEVELOPMENT.zh-CN.md](../DEVELOPMENT.zh-CN.md) — TDD 循环、测试规则、运行
- [research/sim/README.md](../research/sim/README.md) — 完整的台:搭建、
  服务器、对端、测量、坑(俄文原文)
- [ARCHITECTURE.zh-CN.md](ARCHITECTURE.zh-CN.md) — 单元测试到底覆盖了什么
  (分层架构)
