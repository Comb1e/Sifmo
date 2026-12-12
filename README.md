# Sifmo

Sifmo 是一款 Windows 11 原生置顶日历。悬浮窗按北京时间汇总今天起四天的日程和截止事项，月历可查看其他日期。订阅卡片用一行显示每个账户的额度或余额、重置和会员日期。

## 环境要求

- Windows 11 x64。MOOC、校园系统和网页账户登录需要 Microsoft Edge WebView2 Runtime。
- 按需准备 QQ、微信、课程或订阅账户。从聊天和公开活动提取事件时需填写 DeepSeek API Key。

## 安装

安装 Git、Python 3、Rust 1.88+ MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK，然后在 PowerShell 中克隆并打包。

```powershell
git clone https://github.com/Comb1e/Sifmo.git
cd Sifmo
powershell -ExecutionPolicy Bypass -File .\scripts\package.ps1
```

打包结果位于 `dist`。如果 [GitHub Actions](https://github.com/Comb1e/Sifmo/actions/workflows/ci.yml) 上已有成功构建，也可下载该次构建的 `sifmo-windows`。移动程序时，将 `sifmo.exe` 和同级的 `connectors` 文件夹放在一起。

## 快速上手

双击解压目录中的 `sifmo.exe`。从源码打包后，也可在仓库根目录运行以下命令。

```powershell
.\dist\sifmo.exe
```

从托盘打开「设置与来源」。在「常规与 API」中设置快捷键，按需填写 DeepSeek API Key（默认模型 `deepseek-flash`）。启用「随 Windows 登录启动」后，每次开机首次登录会自动刷新。

| 来源 | 配置入口 |
| --- | --- |
| QQ / 微信 | 添加并选中账户，点击「准备账户」，再到「群聊」用「监视 / 取消」选群。只采集已选群。 |
| 中国大学 MOOC | 「连接 MOOC」登录后关闭登录窗口，再到「选择提醒课程 → 读取我的课程列表」，勾选需要提醒的课程学期，点击「保存选择」。 |
| 思源学堂与课表 | 先连接「思源学堂」，再到「本研课表」读取本学期课表和已排考试。 |
| 订阅与余额 | 「添加订阅」，按供应商提示连接账户。Codex 显示每周重置，续费日期显示月日，DeepSeek 等纯余额账户只显示余额。 |
| 公开活动 | 在「公开活动」启用所需来源，跟踪模型发布、额度活动和招聘公告。 |

用托盘「立即刷新」更新所有已启用来源。默认用 `Ctrl+Alt+C` 显示或隐藏悬浮窗，点「月历」按日期查看事项，点日程或订阅卡片查看详情。

## 常见检查

- **刷新范围**　悬浮窗的「刷新」读取思源待办和账户日期。单个来源可在设置页单独刷新。点「更新未完成」查看原因。
- **群聊列表为空**　选中对应账户后重新「准备账户」，再点「刷新群列表」。找不到数据库或依赖时，打开「连接器配置」检查路径。
- **课程没有提醒**　重新读取课程列表，确认课程和当前教学学期已勾选。
- **升级与数据**　退出应用后替换程序包。设置、日程和登录数据存放于 `%LOCALAPPDATA%\Sifmo`，旧安装继续使用 `%LOCALAPPDATA%\LightCalendar`。可从「常规与 API → 打开数据目录」确认实际位置。

在源码打包后的仓库根目录，可用以下命令检查本地状态或验证 DeepSeek API。

```powershell
.\dist\sifmo.exe --check
.\dist\sifmo.exe --verify-api
```

## 详细资料

- [开发约定与代码结构](AGENTS.md)
- [默认设置](config/defaults.toml) · [连接器版本](config/connectors.lock.json) · [订阅供应商](config/subscriptions.json)
- [实现参考](docs/references.md) · [MIT 许可证](LICENSE)
