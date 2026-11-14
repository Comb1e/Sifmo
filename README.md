# 轻日历 · Windows 11

原生 Rust / Win32 悬浮日历，显示北京时间的明天起三天日程。月历可查看历史和未来日期，事件分别标出开始、结束和**截止时间**。Codex 仅显示**每周**额度重置；会员续费、访问到期与 Grok 日期分别记录。

## 环境要求

- Windows 11 x64；Microsoft Edge WebView2 Runtime（MOOC / 网页账户连接时使用）。
- DeepSeek API Key；默认 `deepseek-flash`，首次启动在本机填写。
- 聊天采集需要本机已登录的 QQ / 微信和精确的账户、群 ID。打包版本附带固定版本 CLI；首次初始化需与当前客户端兼容。
- 编译需要 Rust 1.88+ MSVC 工具链、Visual Studio C++ Build Tools、Git、Python 3。

## 安装

保留 `dist/Calendar.exe` 与同级 `connectors` 文件夹，复制到固定目录后启动。打开「设置与来源 → 常规与 API」保存 API 与快捷键，按需添加授权群、MOOC 课程及教学学期，然后点「刷新」。默认快捷键为 `Ctrl+Alt+C`，冲突时可修改。

授权群按账户和精确 ID 绑定；先「验证 CLI」，再「初始化」。QQ 首次解密还需在该账户的连接器 `config.toml` 配置 `sqlcipher_bin` 和 `key_script`；微信可在 `config.json` 填写自定义 `db_dir`。群显示名称不参与匹配。附件目录只读取消息明确引用的本地图片、PDF、Word 文件；微信图片通过群内附件 ID 解码。未下载或无法解码的附件会保留待处理状态。

MOOC 在「MOOC 课程」先连接账户并自行登录，完成后关闭连接窗口，再打开「选择提醒课程 → 读取我的课程列表」。读取包括 MOOC 和 SPOC 的已选课程与教学学期，支持没有学习页链接的新版课程卡片及分页。只勾选需要提醒的课程并保存；新发现课程默认静音。也可粘贴包含 `tid` 的学习页链接。未选课程不会采集，已有事件会隐藏；采集不进入测验作答。

Grok 在「账户日期 → 浏览器登录 Grok」通过独立 Edge / Chrome 窗口登录，完成后关闭该窗口，再点「读取 Grok 账户日期」。登录使用应用专属浏览器资料目录，不再使用可能崩溃或被 OAuth 拒绝的嵌入式浏览器；不会读取个人浏览器资料。浏览器仅在连接、刷新时运行，失败会显示来源错误并保留缓存。缺少确切日期可用手动日期补充。Codex 使用已登录的 Codex CLI，仅读取返回的每周窗口。

开启「随 Windows 登录启动」后，每次开机首次登录自动刷新一次；重开应用、重复登录和睡眠唤醒不会再次自动刷新。API Key 由 Windows DPAPI 保护。数据统一位于 `%LOCALAPPDATA%\LightCalendar`，可用 `CALENDAR_DATA_DIR` 指定独立目录。

从源码打包：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```

## 第一个命令

```powershell
.\dist\Calendar.exe
```

点击「月历」选择日期；点击事件编辑或标记完成、不再显示。截止日期未提供时显示「未注明」，只有日期时显示「时间未注明」，不会补造午夜时间。

## 常用检查

```powershell
.\dist\Calendar.exe --check
.\dist\Calendar.exe --refresh-codex
.\dist\Calendar.exe --discover-courses
.\dist\Calendar.exe --verify-api
.\dist\Calendar.exe --refresh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/collectors.test.cjs
```

`--refresh` 是手动刷新；网络提取与搜索可能产生 DeepSeek 费用。相同内容不会再次提交事件提取，附件识别按内容哈希缓存。账号快照不经过模型。

## 详细资料

- [代码结构与开发约定](AGENTS.md)
- [实际使用的项目、协议与时序参考](docs/references.md)
- [默认来源、样式和限制](config/defaults.toml)
- [聊天连接器固定版本](config/connectors.lock.json)
