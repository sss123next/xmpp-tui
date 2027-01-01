# 截图

以下画面均取自真实仿真台：ejabberd 监听 `127.0.0.1:5322`，账号 `tester@localhost`（资源 `sim`），
对端机器人来自 `research/sim/`。录制使用 VHS (Charmbracelet)，1100×740，Catppuccin Mocha 配色；
每张图都是独立磁带结尾的真实客户端画面，而非设计稿。

## 花名册与连接状态

![花名册](screenshots/01-roster.png)

Status 面板：带 `General` 分组的花名册、联系人在线状态（peer 离线——机器人计时器已到期）、
底部显示本机 JID。Chat 区是连接日志：配置禁用 TLS，登录身份 `tester@localhost/sim`，
服务器声明的 HTTP upload service 与 SOCKS5 代理。

## 私聊与 MAM 历史

![私聊与历史](screenshots/02-chat-mam.png)

`/open peer@localhost`：独立缓冲区标签页，历史记录经 XEP-0313 拉取（「Архив загружен」），
收到的消息显示发送者与完整时间戳，自己发出的显示为 `<me>`。输入框标题切换到目标对象
（`Input → peer@localhost`），底部状态行显示当前 target。

## 输入草稿

![输入框草稿](screenshots/03-input-draft.png)

同一窗口，但输入框中是尚未发送的文本：多行输入、光标就位，`Shift+Enter` 换行，单个 Enter 发送。

## 已发送的消息

![已发送消息](screenshots/04-sent-message.png)

消息从键盘直接发出，作为最后一行进入缓冲区并带时间戳——没有外部客户端或脚本参与。

## 群聊（MUC）

![bots@conference.localhost 房间](screenshots/05-muc-room.png)

`/join bots@conference.localhost`：来自服务器归档的房间历史、在线事件（`tester joined`、
topic 变更）、状态行的未读计数、左侧参与者面板。

## 参与者的列表

![参与者与 /occupants](screenshots/06-occupants.png)

同一房间，机器人在线时拍摄：面板显示 `Participants (3)`，角色来自 affiliation（`@owner`、moderator），
`/occupants` 输出列出各资源的完整 JID，缓冲区保留 join 事件。

## 归档搜索

![FTS5 搜索](screenshots/07-search.png)

`/search клиент`：基于本地历史库的 FTS5 搜索结果——命中部分高亮，前后带上下文行，
按会话分组并显示命中计数。

## 快捷键帮助

![按键说明](screenshots/08-help.png)

`/help`:在聊天窗口内直接列出全部控制键（缓冲区、花名册、hotlist、鼠标、输入历史）。

## 命令补全

![Tab 补全](screenshots/09-tab-completion.png)

空行按 Tab：弹出全部可用 slash 命令的列表并显示选项计数；继续输入即按前缀过滤。

## 文件传输：按路径选文件

![HTTP Upload 的文件选择窗口](screenshots/10-file-picker.png)

`/ft upload ./s` + Tab——与 JID、帮助主题用的是同一个补全窗口，只是挂在路径参数上时显示当前目录内容
（`Files (19/19 · 0-15)`）、按前缀过滤并可翻页；`Enter` 取高亮项，进目录则继续深入。

## MUC：昵称与房间主题

![房间内改昵称和主题](screenshots/11-muc-nick-topic.png)

先 `/nick sss-test`，再 `/topic Планы на неделю`：客户端发出变更并显示服务器的确认——参与者面板改成新
昵称，主题进入缓冲区标题。

## 关于对话方的信息

![联系人卡片（/whois）](screenshots/12-whois-online.png)

对在线联系人的 `/whois peer@localhost`：花名册里对方已上线，卡片给出资源状态与设备列表（这里是一台——机器人）。
`status`/`mood` 两行为空：该测试台上服务器不返回 mood 扩展，卡片于是只到在场状态和设备为止。

## OpenPGP 加密（XEP-0373）

![与机器人的双向 signcrypt](screenshots/13-openpgp-signcrypt.png)

同一个会话、开着 `encrypt = "auto"`：客户端通过 PEP 发布自己的密钥，拉取对方的密钥（「收到 1」），
发出去的消息随即变成加密——消息行和状态栏上的钥匙图标就是证明。机器人的回复同样走 signcrypt 回来并被当场解密；
上面几行是启用 OpenPGP 之前发的普通消息，留作对照。

## 内置在补全窗口里的帮助浏览器

![`/help` 的主题列表与页面](screenshots/14-help-browser.png)

`/help`（后面带空格）+ Tab：同一个补全窗口变身帮助浏览器——左边是主题清单（`Help (43/43 · 0-23)`），
右边是当前选中主题的页面。回车把它打印进缓冲区；底部那行提示说明可以边打字边过滤。

---

未收录：Debug 标签页（原始 stanza）与浅色主题——VHS 终端不透传 Kitty 协议的修饰键
（`Alt+N`/`Ctrl+Tab`），且会替换终端调色板，画面不够说明问题。界面语言切换（`/lang zh`）也没有收录：
一盘磁带的时间里界面来不及整体重绘，画面上只剩命令补全菜单。
