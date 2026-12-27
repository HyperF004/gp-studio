# GP Studio 开发指南

## 从源码运行

需要 Windows 10 / 11 和稳定版 Rust 工具链。

```powershell
cargo build --release
.\target\release\gp-studio.exe "D:\scores\song.gp"
```

直接双击程序会回到首页；也可以把谱面路径作为参数传入，或者用 `gp-studio.exe --help` 查看用法。Release 构建会把 SoundFont 嵌入可执行文件，运行时不依赖外部 SoundFont；原生 Facet 引擎所需的 3 个 MinGW 运行库放在程序旁边。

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

- 第三方分析插件的目录约定、`plugin.json` 字段、C ABI 以及 Rust / C / C++ / Python 示例见 [插件系统](plugins.md)。仓库里的两个示例可以用 `scripts/build_plugins.ps1` 构建并安装到根目录 `plugins/`；`build.ps1` 打包时会一并带上。
- 自定义音源需要实现的 trait、实时线程约束、标准格式对照与最小示例见 [音源接口与 LINE-IN](sound-source-interface.md)。

## 测试

```powershell
cargo test --workspace
```

测试覆盖各引擎 crate、GP8/GPX 实际文件载入、内嵌 SoundFont 解析与吉他音色存在性、MIDI 到 PCM 的渲染链路、延迟消息排序，以及击勾弦、点弦、Let Ring、连音与钢琴双谱表回放等行为。
