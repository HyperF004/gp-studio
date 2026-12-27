# GP Studio

**把乐谱读清，把音乐听见。**

GP Studio 是一个在 Windows 和 macOS 上本地运行的 Guitar Pro 乐谱阅读与多轨练习播放器。它用 Rust 写成，界面和谱面都由原生代码绘制：打开 `.gp`、`.gpx` 或 `.gpif`，就可以看谱、听整支乐队演奏，或者把速度慢下来，跟着某一条音轨练。

没有浏览器套壳，没有本地服务器，也不需要联网下载音色。安装包自带完整的 GeneralUser GS SoundFont，双击就能用。

![GP Studio 五线谱与 TAB 同屏练习](docs/screenshot.png)

<p align="center"><sub>GP Studio v0.2.1 · 五线谱与 TAB 逐拍对齐，底部可直接调节音量、声像和练习速度。</sub></p>

## 下载

到 [Releases](https://github.com/HyperF004/gp-studio/releases/latest) 下载最新版：

- **安装版** `GPStudio-0.2.2-win64-setup.exe`：推荐。按当前用户安装，可以创建快捷方式，也可以关联 Guitar Pro 谱面文件。
- **便携版** `GPStudio-0.2.2-win64-portable.zip`：解压后运行 `GPStudio.exe`。最近打开的谱子和混音设置仍保存在本机用户目录。
- **macOS 通用版** `GPStudio-0.2.2-macOS-universal.zip` 支持 macOS 12 及以上的 Intel 和 Apple Silicon 设备。使用临时签名，未经 Apple 公证，不支持 Windows DLL 效果器。[对应源码](https://github.com/HyperF004/gp-studio/tree/codex/macos-v0.2.2)

Windows 版需要 Windows 10 / 11 x64。安装包没有购买商业代码签名证书，首次运行时 Windows 可能提示“未知发布者”；文件校验值见对应的 Release 说明。

## 你能用它做什么

### 读谱：给每一行谱子足够的空间

乐谱是这里的主角。视图可以在五线谱和 TAB 之间切换，缩放范围是 50%–400%。改变窗口大小或缩放比例时，小节和谱行会按可用宽度重新安排：密集的乐句得到更多位置，空小节收紧，不会只是把整页生硬地放大。

页面按实际显示像素重新光栅化，高倍缩放和高分屏上依然清楚。每条音轨都能独立选择谱式。吉他和贝斯默认用 TAB，人声与键盘默认用五线谱，鼓组使用专用鼓谱。点击音轨旁的「⋯」，选择「五线谱 + TAB」即可对照音高和指法。

钢琴声部会用完整的**大谱表**显示：右手在高音谱表，左手在低音谱表，两边有各自的谱号、调号与拍号，小节的纵线上下贯通，左侧用花括号连在一起。左手不是装饰，它和右手一样参与回放。

吉他六线谱和贝斯四线谱则保留演奏者熟悉的阅读方式：弦线左边竖排 `T / A / B`，击弦、勾弦、点弦的 `H / P / T` 分开标在谱上方，滑弦用细斜线标在两个品位之间，滑入、滑出按音高方向标在音符一侧，推弦有 `¼ / ½ / full` 的幅度和箭头，掌根闷音用 `P.M.` 虚线贯穿整段；一小节和两小节的重复记谱也用对应重复符号直接排在谱中，两小节重复符号横跨相邻小节线。五线谱中的时值、休止符、附点、连音线与临时升降号使用 Bravura 字形排印。

### 回放：听见技巧，也听见低音

内置 GeneralUser GS 音源，并把常用音色整理成 62 个 General MIDI 乐器组：吉他、贝斯、键盘、管弦、铜管、合成器等等。每条音轨可以选择自己的音色；谱面声明的音色已知时会直接采用，鼓轨按 GM 打击乐通道播放。

回放不只数拍子。连音线会合成一个持续的音；推弦通过独立的弯音通道送出曲线，不把同轨的伴奏音一起拉跑；击勾弦和点弦的落点更轻，掌根闷音更短更闷；还可以打开自动扫弦，让和弦按设定的方向和 8–25 ms 的弦间间隔依次响起。三连音等连音组按真实比例计时。

电吉他音轨可以在 **SONFORM: Facet 物理建模** 和 **Geoff's Guitar DI 实录采样** 之间切换。连续击弦、勾弦和点弦时，引擎会减小相邻音符的音量落差，保留触弦瞬间的细节。箱体提供三种预设，也支持加载自定义 IR WAV 和调节七段均衡器。

### 对照与混音：一支乐队，也可以只留一条声部

每一条音轨都有自己的音色、音量、声像、静音和独奏。想听清主音吉他的揉弦，就独奏它；想跟着整首编曲练习，就把全部声部放回来。设置会随乐谱保存在本机，下次打开还是熟悉的混音。

需要对照指法时，可以把几个声部叠加成多轨总谱。整组谱表由左侧一条闭合线连在一起，共享小节线；回放时每个声部都有自己的指针，落在各自节奏的位置上。

电吉他音轨还有独立的 **WT-Duskboard Pedal Pack 效果器链**：在音轨的「⋯」菜单里打开效果器窗口，可从效果器库添加单块、调整顺序、旁通开关、恢复默认参数并保存到本机。把环境变量 `GP_STUDIO_PEDAL_DIR` 指向本机 WT-Duskboard 的 `Pedal Pack` 目录即可加载；效果器包不随 GP Studio 安装包分发，没有安装时 Facet 干声和 SoundFont 仍可正常使用。

### 练习：慢一点，再来一遍

底部标尺显示小节位置，拖动播放指针即可定位。点击速度表可在 30% 到 170% 之间调整，双击表盘恢复原速。遇到难句就圈出几个小节循环，或者打开跟随滚动，让谱面自己追着播放指针走。点击谱面任意位置可以直接定位，键盘上的空格、方向键、Home、End 也都能控制播放。

左键点击节拍器开关，右键单独调节节拍器音量。拖动音轨区上沿可以调整混音台高度。点击播放条的插头打开 LINE-IN。Windows 版需先安装声卡的 ASIO 驱动，不会自动切到系统麦克风。可直通监听、选择音轨效果链或自定义效果链。录制保存为单声道 WAV 干声，监听效果不会写入录音。

### 本地优先，也留了扩展的门

- **只读你的谱子，不上传任何东西。** 应用没有网络请求，没有遥测，也不会把乐谱传到云端。
- **全部格式在本机解析。** 支持 GP8 `.gp`（ZIP 容器内的 GPIF）、`.gpx`（BCFZ/BCFS）和裸 `.gpif`；旧版 GP3–GP5 二进制格式尚未完整支持，打开时会明确提示。
- **插件可以写，但不能改谱。** 插件是带 `plugin.json` 的本地 DLL，只能读取乐谱的只读投影，结果会显示成报告。仓库内附有计数和练习计划两个示例。
- **音源可以换。** 公开的 `gp-sound::SoundSource` 把 MIDI 回放和具体音源隔开，内置 SoundFont 音源只是它的一个实现。

## 再看几张实际界面

| 吉他 TAB | 电吉他效果链 |
| :---: | :---: |
| ![和弦练习的 TAB 谱面](docs/screenshots/lead-guitar-tab.png) | ![效果链和效果器库](docs/screenshots/effects.png) |
| 放大六线谱，跟着指针看清每一拍的指法。 | 从右侧效果器库挑选单块，调整顺序和参数。 |

| 首页 | 音源与音色 |
| :---: | :---: |
| ![首页与最近练习](docs/screenshots/home.png) | ![音源与音色设置](docs/screenshots/settings.png) |
| 打开新乐谱，或继续最近的练习。 | 调整吉他增益、起音和指法细节。 |

## 从源码运行

需要 Windows 10 / 11 和稳定版 Rust 工具链。

```powershell
cargo build --release
.\target\release\gp-studio.exe "D:\scores\song.gp"
```

直接双击程序会回到首页；也可以把谱面路径作为参数传入，或者用 `gp-studio.exe --help` 查看用法。Release 构建会把 SoundFont 嵌入可执行文件，所以程序本体约 61 MB，不依赖外部 SoundFont；原生 Facet 引擎所需的 3 个 MinGW 运行库放在程序旁边。

> 使用 GNU 工具链（`x86_64-pc-windows-gnu`）时，需要把 MinGW 的 `dlltool.exe`、`as.exe` 和 C++ 编译器放进 `PATH`；也可用 `GP_FACET_CXX` 指向 `g++.exe`，构建脚本会从同一目录找到配套的 `ar.exe`。没有 C++ 编译器时仍可编译 Rust 部分，但会退回仅 SoundFont，不包含 Facet 音源。发布到其他机器时，请同时带上 `libstdc++-6.dll`、`libgcc_s_seh-1.dll` 和 `libwinpthread-1.dll`。

## 格式支持

| 格式 | 打开 | 排版 | 回放 | 说明 |
| --- | :---: | :---: | :---: | --- |
| GP8 `.gp` | 是 | 是 | 是 | ZIP 容器 + GPIF XML |
| `.gpx` | 是 | 是 | 是 | BCFZ 压缩的 BCFS 容器 |
| 裸 `.gpif` | 是 | 是 | 是 | 未压缩的 GPIF 文档 |
| GP3 / GP4 / GP5 二进制 | 部分 | 否 | 否 | 只有文件头与部分字段解析，完整模型尚未完成 |

乐谱解析全部由仓库自己的 crate 完成，没有使用 PyGuitarPro 或其他第三方 GP 解析器。

## 工程结构

```text
crates/
  gp-container/   .gp ZIP 与 .gpx BCFZ/BCFS 容器读取
  gp-gpif/        GPIF XML 模型与乐谱元数据
  gp-layout/      横向 / 纵向页面布局
  gp-render/      音符排印、SVG、时间轴、音高提取与共享小节时钟
  gp-sound/       公开的 SoundSource 契约：MIDI 事件与立体声块，不依赖 GP
  gp-studio/      原生桌面应用
    src/main.rs        eframe/egui 窗口、文件库、混音台、走带与播放指针
    src/score.rs       GPIF 载入、SVG 页面、resvg 光栅化、GPX 音高兜底与鼓件映射
    src/audio.rs       SoundSource 宿主：事件调度、主增益、cpal 输出与 LINE-IN 混音
    src/facet.rs       SONFORM: Facet 物理建模吉他的 Rust 封装与分轨音源
    src/pedalhost.rs   WT-Duskboard Pedal Pack 原生 DLL 宿主与参数持久化
    src/ui_shell/fx.rs 效果器链、踏板面板与效果器库界面
    cxx/facet/         随源保留许可的 Facet C++ 引擎与适配层
    src/soundfont.rs   基于 RustySynth 与 GeneralUser GS 的内置音源适配器
    src/linein.rs      输入采集、包络、噪声门、限幅、环形缓冲与监听
assets/
  GeneralUser-GS.sf2          内嵌的 GM/GS SoundFont（2.0.3）
  GeneralUser-GS-LICENSE.txt  上游音源许可
```

应用窗口、控件和文字全部由 eframe/egui 自绘；谱面由 resvg 与 tiny-skia 直接光栅化成纹理；声音由 RustySynth、GeneralUser GS 与 cpal 产生。整个程序是一个原生进程，不开监听端口，也不启动浏览器进程。

所有音轨共用一条小节时钟（取每个主小节里最长的节奏网格），所以切换正在看的音轨或声部不会改变时间轴。反复记号对所有声部按同样方式展开；静音、独奏或更换音色会在当前播放位置重新同步，音量和声像则实时生效。

## 插件与音源开发

- 第三方分析插件的目录约定、`plugin.json` 字段、C ABI 以及 Rust / C / C++ / Python 示例见 [插件系统](docs/plugins.md)。仓库里的两个示例可以用 `scripts/build_plugins.ps1` 构建并安装到根目录 `plugins/`；`build.ps1` 打包时会一并带上。
- 自定义音源需要实现的 trait、实时线程约束、标准格式对照与最小示例见 [音源接口与 LINE-IN](docs/sound-source-interface.md)。

## 测试

```powershell
cargo test --workspace
```

测试覆盖各引擎 crate、GP8/GPX 实际文件载入、内嵌 SoundFont 解析与吉他音色存在性、MIDI 到 PCM 的渲染链路、延迟消息排序，以及击勾弦、点弦、Let Ring、连音与钢琴双谱表回放等行为。

## 第三方与许可

- GP Studio 整体以 **GNU AGPL-3.0-only** 发布。完整许可原文见 [LICENSE](LICENSE)，本项目版权声明与上游署名见 [NOTICE](NOTICE)。
- **SONFORM: Facet**：WTdusk 的物理建模电吉他引擎，采用 **GNU AGPL-3.0-only**。上游：<https://github.com/WTdusk/sonform-facet>。引擎源码随本仓库保留在其原始许可下，C ABI 适配层编译并链接进发布程序；原版权与许可声明未被移除。
- **WT-Duskboard（Pedal Pack）**：WTdusk 的原生单块效果器项目。上游：<https://github.com/WTdusk/WT-Duskboard>。WT-Duskboard 主项目采用 **GNU AGPL-3.0-or-later**；各独立 Pedal Pack 的版权、算法署名和许可写在各自目录的 `LICENSE` 与 `Description.txt` 中。本仓库包含效果器宿主、界面与对接代码，不内置 Pedal Pack 的 DLL、美术或模型；运行时从本机安装位置加载，分发这些包时须随对应包遵守其自身许可。
- **Geoff's Guitar DI** 由 Geoffrey Waggott 制作，详见 [采样许可](assets/geoffs-guitar-di/LICENSE)。
- **RustySynth 1.3.8**：Sinshu 的纯 Rust SoundFont 合成器，MIT 许可。上游：<https://github.com/sinshu/rustysynth>
- **GeneralUser GS 2.0.3**：S. Christian Collins 制作的 SoundFont，可按作者许可随软件分发。上游：<https://github.com/mrbumpy409/GeneralUser-GS>；许可原文在 `assets/GeneralUser-GS-LICENSE.txt`。
- 其他随源或随包的第三方组件（例如 Bravura 字体的 `assets/Bravura-OFL.txt`）继续适用各自许可。`AGPL-3.0-only` 是对本项目组合作品的整体许可，不取代第三方组件各自的许可声明。
