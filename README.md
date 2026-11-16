# 轻日历 · Windows 11

原生 Rust / Win32 悬浮日历，显示北京时间的明天起三天日程。月历可查看历史和未来日期。有开始和结束的事项只出现在这两天。点开日期后，右侧每条事件分别标为「开始」或「结束」；同一天则标为「开始-结束」。日期格子只显示事项数量。卡片上的时间只保留**截止时间**，写明了具体截止的用琥珀色标出。Codex 仅显示**每周**额度重置，月历里标为截止；会员续费、访问到期与 Grok 日期分别记录。界面采用宋体风格的 `Noto Serif SC` 衬线字体，文字统一加粗（700），涵盖悬浮窗、月历、按钮与设置。可在 `theme.font_family` / `theme.font_weight` 修改；建议安装该字体。

## 环境要求

- Windows 11 x64；Microsoft Edge WebView2 Runtime（MOOC、思源学堂与网页账户连接时使用）。
- DeepSeek API Key；默认 `deepseek-flash`，首次启动在本机填写。
- 聊天采集需要本机 QQ / 微信。微信和 QQ 分开设置：添加账户后点一次「准备账户」，再打开「群聊」选择要监视的群。QQ 不必事先打开，准备账户会自己启动；打包版本附带固定版本 CLI。
- 编译需要 Rust 1.88+ MSVC 工具链、Visual Studio C++ Build Tools、Git、Python 3。

## 安装

保留 `dist/Calendar.exe` 与同级 `connectors` 文件夹，复制到固定目录后启动。更新时只替换这两个程序文件。日程、完成状态、API Key、MOOC / Grok / 思源学堂登录和聊天账户配置都在 `%LOCALAPPDATA%\LightCalendar`，替换程序不会清空它们。已经验证过的附带 CLI，在固定版本核对通过后继续使用原来的账户目录，不需要重新登录。自行指定的 CLI 若文件被换掉，需要重新验证，原配置目录仍保留。

打开「设置与来源 → 常规与 API」保存 API 与快捷键，按需添加微信或 QQ 账户、MOOC 课程及教学学期，然后点「刷新」。默认快捷键为 `Ctrl+Alt+C`，冲突时可修改。

微信和 QQ 分开展示。先在对应页添加账户，**单击账户**后点「准备账户」。这一步会查找连接器配置、验证 CLI、初始化，并获取仍在的群。账户页只放账户。点「群聊」打开单独窗口，按名称查找，点选后用「监视 / 取消」。已监视的群排在前面，其余按名称排列。同名群会在名称后标出群标识。已退出的群不列出。每行标出已读到的时间。第一次监视会从最早的聊天记录读到当前时间；若一次读不完，下次从中断处继续更早的记录。读完以后，刷新只读取尚未读过的新消息。未监视的群不会采集。

连接器路径留空时按平台选择附带的 CLI，资料目录按账户独立创建。QQ 会按号查找 `nt_msg.db`（文档目录和各磁盘浅层 `Tencent Files`），并在程序目录、下载、桌面、文档和 PATH 中查找唯一的 `sqlcipher.exe` 与 `windows_ntqq_get_key.ps1`。准备账户从 QQ 安装目录自己启动 QQ 读取密钥；若 QQ 已经打开，会先关闭再启动。登录窗口出现时在该窗口登录，不要另外开一个 QQ。微信会按账户目录名查找 `db_storage`，请先登录微信。只找到一个路径时直接写入配置；多个或找不到时，在「连接器配置」里指定，打开该页也会先查找一遍。没有选中账户、缺少依赖、读取权限不足、账户不符或没有匹配密钥会明确提示。Windows 拒绝微信进程读取时，按错误提示以管理员身份仅重试准备账户，之后恢复普通运行。之后新群在群聊窗口点「刷新群列表」。

群列表只保存群标识和显示名。QQ 行显示群名称，群号只用于精确读取；两个仍在的群如果名称相同，行上会同时标出群号。已退出的群不进入列表。附件目录只读取消息明确引用的本地图片、PDF、Word 文件；微信图片通过群内附件 ID 解码。未下载或无法解码的附件会保留待处理状态。

MOOC 在「MOOC 课程」先连接账户并自行登录，完成后关闭连接窗口，再打开「选择提醒课程 → 读取我的课程列表」。读取包括 MOOC 和 SPOC 的已选课程与教学学期，支持没有学习页链接的新版课程卡片及分页。只勾选需要提醒的课程并保存；新发现课程默认静音。也可粘贴包含 `tid` 的学习页链接。未选课程不会采集，已有事件会隐藏；采集不进入测验作答。测验或作业已有一次作答即标为已完成。

思源学堂 2.0 在「思源学堂」点「连接思源学堂」。在 WebVPN 页面登录并进入学堂后，窗口会自动关闭并读入待办。这次登录写在 `%LOCALAPPDATA%\LightCalendar`，重启或只替换程序文件后都会直接读取，不经过模型。待办按返回的截止时间出现在悬浮窗和月历；没有截止时间的仍保留，并出现在月历的待确认里。待办从学堂列表消失后记为已完成。停用后已保存的待办不再显示。会话失效时会再打开登录窗口。

Grok 优先使用已登录的 Grok CLI：在 Grok CLI 完成 `grok login` 后，点「账户日期 → 读取 Grok 重置时间」。程序只读当前用户 `.grok/auth.json`，通过原生 WinHTTP 查询与 CC Switch 相同的账单接口；不启动 CLI / 浏览器、不修改或复制凭据、不经过模型。其他登录文件可在「Grok CLI 登录文件」指定。令牌失效时由 Grok CLI 更新登录，日历保留上次日期；不会推算后续重置。账单周期结束不会当作会员到期，会员日期可单独手动填写。

未配置 CLI 登录时，保留「浏览器登录 Grok」的独立 Edge / Chrome 页面读取方式作为回退；完成登录需先关闭连接窗口，日期是否可读取取决于账户页面是否明确提供时间。不会读取个人浏览器资料。Codex 使用已登录的 Codex CLI，仅读取返回的每周窗口。

开启「随 Windows 登录启动」后，每次开机首次登录自动刷新一次；重开应用、重复登录和睡眠唤醒不会再次自动刷新。API Key 由 Windows DPAPI 保护。数据统一位于 `%LOCALAPPDATA%\LightCalendar`，可用 `CALENDAR_DATA_DIR` 指定独立目录。

从源码打包：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```

## 第一个命令

```powershell
.\dist\Calendar.exe
```

点击「月历」选择日期；点击事件卡片可编辑。悬浮窗和月历日程各有「未完成」「已完成」「热点信息」三列，点按切换。模型发布在「热点信息」，按时间从新到旧排列，没有时间的排在最后；完成状态不改变这一列，卡片上也没有完成按钮。其余事项在「未完成」和「已完成」，按截止时间从早到晚排列，没有截止时间的排在最后。卡片上的「已完成」和「恢复」把该项移到另一完成列。悬浮窗只显示明天起三天里开始、结束或截止落在这三天的事件，跨天事项不会占满中间每一天。截止日期未提供时显示「未注明」，只有日期时显示「时间未注明」，不会补造午夜时间。

## 常用检查

```powershell
.\dist\Calendar.exe --check
.\dist\Calendar.exe --refresh-codex
.\dist\Calendar.exe --refresh-grok
.\dist\Calendar.exe --refresh-syxt
.\dist\Calendar.exe --discover-courses
.\dist\Calendar.exe --verify-api
.\dist\Calendar.exe --refresh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/collectors.test.cjs
python tests/connectors_test.py
```

`--refresh` 是手动刷新；网络提取与搜索可能产生 DeepSeek 费用。相同内容不会再次提交事件提取，附件识别按内容哈希缓存。账号快照不经过模型。

## 详细资料

- [代码结构与开发约定](AGENTS.md)
- [实际使用的项目、协议与时序参考](docs/references.md)
- [默认来源、样式和限制](config/defaults.toml)
- [聊天连接器固定版本](config/connectors.lock.json)
