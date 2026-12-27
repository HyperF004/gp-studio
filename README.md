# <img src="assets/gp-studio-logo-v3.svg" width="44" height="44" align="absmiddle" alt=""> GP Studio

在 Windows 和 macOS 上打开 Guitar Pro 乐谱，边看谱边听多轨伴奏。你可以单独听一条吉他声部，放慢速度练习，再把这条音轨静音，接上自己的吉他跟着乐队弹。

[下载 GP Studio](https://github.com/HyperF004/gp-studio/releases/latest) · [接入吉他并录音](#接入吉他并录音) · [开发指南](docs/development.md)

![五线谱和 TAB 同步播放，底部是音轨电平、节拍器和速度控制](docs/screenshot.png)

## 接入吉他并录音

点击播放条右侧的**插头**打开 LINE-IN。右侧面板显示输入和总输出电平，左侧可以继续看谱。

1. **接入声卡**　Windows 下先安装声卡的 ASIO 驱动，在侧栏选中驱动并点击「启用输入」。macOS 使用系统音频输入。
2. **选监听音色**　打开「监听输出」，可以直通监听、沿用某条音轨的效果链，或为自己的吉他单独配置效果链。输入增益和监听增益可以分开调节。
3. **录下演奏**　点击「开始录音」选择保存位置，弹完后点击「停止并保存」。文件为 **32 位浮点单声道 WAV**，保留输入增益。监听效果、伴奏和节拍器都不会录进文件。

![LINE-IN 侧栏中的 ASIO 设备、双电平表、自定义效果链和干声录音](docs/screenshots/line-in.png)

## 看谱与跟练

把 `.gp`、`.gpx` 或 `.gpif` 拖进窗口，或按 **Ctrl+O** 打开。首页可滚动浏览最近十份乐谱，点击「查看全部」展开完整记录。乐谱在本机解析，内置音源可离线播放。

- **按声部选谱**　吉他和贝斯默认显示 TAB，人声和键盘用五线谱，鼓组用鼓谱。点击音轨旁的「⋯」选择「五线谱 + TAB」，就能逐拍对照音高和指法。也可以同时显示多个声部。
- **读懂指法**　谱面标出击弦、勾弦、点弦、滑弦、推弦幅度和掌根闷音。缩放范围为 50%–400%，小节会随窗口宽度重新排列。
- **拆开难句**　点击谱面或拖动底部标尺定位，按空格播放或暂停。用速度表在 30%–170% 之间调速，双击恢复原速。可以循环练习，右键点击节拍器可单独调节音量。

| 首页与最近乐谱（示例） | 吉他 TAB |
| :---: | :---: |
| ![最近乐谱列表和查看全部入口](docs/screenshots/home.png) | ![六线谱上的和弦与节奏](docs/screenshots/lead-guitar-tab.png) |

## 调整伴奏和吉他音色

在底部混音台用 **S** 独奏、**M** 静音，分别调整音量和声像。拖动上沿可以给谱面留出更多空间。音轨设置随乐谱保存在本机。

电吉他可在 **SONFORM: Facet** 物理建模和 **Geoff's Guitar DI** 实录采样之间切换。设置中可以调节智能混音强度、泛音、钢弦质感和拨弦噪声，也能查看实时音频性能。

点击音轨旁的「⋯」打开效果器，添加和排列单块、旁通试听、保存预设。箱体支持三种预设、自定义 IR WAV 和七段均衡。

| 效果器链与单块库 | 音源与音色 |
| :---: | :---: |
| ![噪声门、过载、延迟和混响](docs/screenshots/effects.png) | ![实时音频性能、吉他音源和智能混音设置](docs/screenshots/settings.png) |

图中单块来自独立的 WT-Duskboard Pedal Pack。Windows 用户可将环境变量 `GP_STUDIO_PEDAL_DIR` 指向本机的 `Pedal Pack` 目录，再启动 GP Studio。安装包不含这些单块，未安装时仍可使用内置音源。

## 下载与运行

[发布页](https://github.com/HyperF004/gp-studio/releases/latest) 提供安装包、便携包和 SHA-256 校验值。

- **Windows 10 / 11 x64**　安装版可关联乐谱文件。便携版完整解压后运行 `GPStudio.exe`，保留同目录的 DLL、assets 和 plugins。程序未使用商业代码签名，系统可能提示未知发布者。
- **macOS 12 及以上**　通用版支持 Apple Silicon 和 Intel。解压后将 `GP Studio.app` 放入应用程序目录。应用采用临时签名，未经 Apple 公证，不支持 Windows DLL 效果器。

## 第三方与许可

- GP Studio 整体以 **GNU AGPL-3.0-only** 发布。完整许可原文见 [LICENSE](LICENSE)，本项目版权声明与上游署名见 [NOTICE](NOTICE)。
- **SONFORM: Facet**：WTdusk 的物理建模电吉他引擎，采用 **GNU AGPL-3.0-only**。上游：<https://github.com/WTdusk/sonform-facet>。引擎源码随本仓库保留在其原始许可下，C ABI 适配层编译并链接进发布程序；原版权与许可声明未被移除。
- **WT-Duskboard（Pedal Pack）**：WTdusk 的原生单块效果器项目。上游：<https://github.com/WTdusk/WT-Duskboard>。WT-Duskboard 主项目采用 **GNU AGPL-3.0-or-later**；各独立 Pedal Pack 的版权、算法署名和许可写在各自目录的 `LICENSE` 与 `Description.txt` 中。本仓库包含效果器宿主、界面与对接代码，不内置 Pedal Pack 的 DLL、美术或模型；运行时从本机安装位置加载，分发这些包时须随对应包遵守其自身许可。
- **Geoff's Guitar DI** 由 Geoffrey Waggott 制作，详见 [采样许可](assets/geoffs-guitar-di/LICENSE)。
- **RustySynth 1.3.8**：Sinshu 的纯 Rust SoundFont 合成器，MIT 许可。上游：<https://github.com/sinshu/rustysynth>
- **GeneralUser GS 2.0.3**：S. Christian Collins 制作的 SoundFont，可按作者许可随软件分发。上游：<https://github.com/mrbumpy409/GeneralUser-GS>；许可原文在 `assets/GeneralUser-GS-LICENSE.txt`。
- 其他随源或随包的第三方组件（例如 Bravura 字体的 `assets/Bravura-OFL.txt`）继续适用各自许可。`AGPL-3.0-only` 是对本项目组合作品的整体许可，不取代第三方组件各自的许可声明。
