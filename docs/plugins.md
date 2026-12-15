# GP Studio 插件开发指南

> **版本状态**：本文对应 main 分支。插件 ABI（api: 1）已经定型，后续若要破坏性变更会提升 ABI 版本号；本文描述的目录、清单与 JSON 契约以当前代码为准。

GP Studio 的插件是**进程内的原生动态库**。宿主不做脚本解释，也不通过网络通信：它扫描插件目录、读取 `plugin.json`、加载 DLL、按 C ABI 调用导出函数，拿到一段 JSON 文本后渲染成界面里的报告。因此插件可以用任何能生成 DLL 并导出 C 符号的语言编写：Rust、C、C++、Zig、Delphi，甚至 Python（用于测试驱动，见第八节）。

本文目标：照着做完，你就能得到一个在 GP Studio 里能被扫描、能执行 `analyze`、能显示报告的插件。

## 一、插件系统是什么

- **一个插件 = 一个目录**，目录里有 `plugin.json`（清单）和它声明的动态库（Windows 上是 `.dll`）。
- **四个 C 符号**是全部 ABI：`gp_plugin_abi_version`、`gp_plugin_manifest`、`gp_plugin_invoke`、`gp_plugin_free_string`。
- **全部数据都是 UTF-8 JSON 字符串**：请求是一段 JSON，响应也是一段 JSON。没有二进制结构体，没有跨模块的内存所有权转移（字符串由插件分配、宿主用 `gp_plugin_free_string` 释放）。
- **插件是只读的分析器**：宿主把当前乐谱投影成 `DocumentInfo` 交给插件，插件返回结构化报告；插件不能修改乐谱、不能操作界面。
- **可替换、可失败**：一个插件清单非法、DLL 加载失败或调用超时，只会让这一个插件变成“不可用/已停用”，其它插件照常工作。

调用时序：

~~~text
宿主启动/重新扫描
  └─ 扫描 plugins/ 下的一级子目录（按目录名排序）
       ├─ 读取 plugin.json → 解析 + 校验（id / api / library / commands）
       ├─ 加载 library 指向的 DLL，取四个导出符号
       ├─ 调 gp_plugin_abi_version()，必须等于 1
       └─ 状态：就绪 / 不可用（原因）

用户触发命令 analyze
  └─ 宿主序列化 InvokeRequest → 工作线程调用 gp_plugin_invoke("analyze", json)
       └─ 2.5 秒内返回 UTF-8 JSON → 校验并截断 → 渲染 Report
            └─ 宿主调用 gp_plugin_free_string(返回的指针)
~~~

## 二、目录约定与安装位置

插件目录结构：

~~~text
plugins/
  note-counter/
    plugin.json            # 清单，必须是这个文件名
    gp_note_counter.dll    # 文件名必须与清单里的 library 一致
  practice-plan/
    plugin.json
    gp_practice_plan.dll
~~~

规则：

1. 宿主只扫描 `plugins/` 的**一级子目录**；散落在 `plugins/` 根下的文件会被忽略。
2. 每个子目录必须含 `plugin.json`。目录名只用于展示与排序，插件的身份由 `id` 决定。
3. 动态库必须在**插件自己的目录**里：`library` 只能是单个文件名（不得为空，不得含 `..` 或 `/`，也不要用 `\` 写路径）。
4. 插件要加载的其它原生依赖（例如第三方 DLL）应放在同一个目录或系统可搜索的位置，否则加载会失败。
5. DLL 必须是 64 位，与宿主一致。

宿主按下面的顺序扫描插件根目录；两个位置都存在时会**合并成一份列表**，同一个插件 `id` 以先扫描到的为准（同一路径不会被重复加载）：

| 优先级 | 位置 | 典型场景 |
|---|---|---|
| 1 | 可执行文件同级的 `plugins/` | 已安装/已打包的 GP Studio（`dist\GPStudio\plugins`） |
| 2 | 当前工作目录下的 `plugins/` | 从仓库根运行 `cargo run` 或调试版本 |

开发期建议：在仓库根执行 `pwsh -File scripts\build_plugins.ps1`，它会把示例插件构建并安装到仓库根 `plugins/`；然后在仓库根启动程序，或把 `plugins/` 复制到 `target\release\`（与 exe 同级）以验证打包布局。

## 三、plugin.json 字段表

`plugin.json` 是一个 UTF-8 JSON 对象（建议无 BOM）。宿主以它为准做发现与校验；`gp_plugin_manifest()` 返回同一份清单内容（Rust SDK 由 `Plugin::manifest()` 自动生成，无需手写 JSON）。

| 字段 | 类型 | 必填 | 说明与限制 |
|---|---|---|---|
| `id` | string | 是 | 插件唯一标识。长度 1–96，只允许 ASCII 字母、数字、`.`、`-`、`_`（推荐反向域名风格，如 `studio.gp.note-counter`）。重复 id 时先扫描到的目录生效。 |
| `name` | string | 是 | 展示名称，可用中文（如 `音符统计`）。 |
| `version` | string | 是 | 插件自身版本，建议语义化版本，如 `0.1.0`。 |
| `api` | number | 是 | 插件 ABI 版本，**当前必须为 `1`**；与 `gp_plugin_abi_version()` 的返回值、以及请求里的 `api` 保持一致。 |
| `library` | string | 是 | 同目录下的动态库文件名，如 `gp_note_counter.dll`。不得为空，不得包含 `/`、`\` 或 `..`。 |
| `description` | string | 否 | 一句话说明，缺省为 `""`。 |
| `author` | string | 否 | 作者/组织，缺省为 `""`。 |
| `commands` | string[] | 是 | 插件支持的命令列表，`analyze` 是目前唯一约定的命令；数组不能为空。宿主只会把清单里声明过的命令路由给插件。 |

清单校验失败（`id` 非法 / `api` ≠ 1 / `library` 非法 / `commands` 为空 / JSON 解析失败）时，插件状态直接是“不可用”，不会加载 DLL，原因显示在插件列表里。未列出的未知字段会被忽略，方便你加自定义元数据。

最小可用清单：

~~~json
{
  "id": "studio.gp.note-counter",
  "name": "音符统计",
  "version": "0.1.0",
  "api": 1,
  "library": "gp_note_counter.dll",
  "description": "统计每条音轨的音符、音域与技巧数量",
  "author": "GP Studio",
  "commands": ["analyze"]
}
~~~

## 四、ABI：四个 C 函数

~~~c
uint32_t gp_plugin_abi_version(void);
const char* gp_plugin_manifest(void);
char* gp_plugin_invoke(const char* command, const char* payload_json);
void gp_plugin_free_string(char* ptr);
~~~

| 函数 | 方向 | 约定 |
|---|---|---|
| `gp_plugin_abi_version` | 插件 → 宿主 | 返回编译时所针对的 ABI 版本，当前为 `1`。必须与清单 `api` 一致，否则插件“不可用”。 |
| `gp_plugin_manifest` | 插件 → 宿主 | 返回**插件常驻**的 NUL 结尾 UTF-8 JSON（清单内容）。指针在插件生命周期内有效，宿主只读、不释放。 |
| `gp_plugin_invoke` | 双向 | `command` 是命令名（如 `analyze`），`payload_json` 是 `InvokeRequest` 的 JSON（宿主总是传，可能为 NULL）。返回**插件分配的** NUL 结尾 UTF-8 JSON（`InvokeResponse`）；返回 NULL 视为失败。 |
| `gp_plugin_free_string` | 宿主 → 插件 | 宿主读完 `gp_plugin_invoke` 的返回值后调用它释放。实现必须是幂等的空指针安全（`free_string(NULL)` 直接返回）。 |

内存与调用约定要点：

- **返回值由插件分配，宿主用 `gp_plugin_free_string` 释放**。不要返回静态字符串或栈缓冲区给 `gp_plugin_invoke`，也不要让宿主去 `free`；只有 `gp_plugin_manifest` 返回的常量字符串由插件自己长期持有、永不释放。
- 全部字符串都是 **NUL 结尾 UTF-8**；不要返回非 UTF-8 或带内嵌 NUL 的数据。
- C ABI（Windows x64 上只有一种调用约定，无需额外标注）；C++ 必须用 `extern "C"`，否则符号会被名字修饰，宿主找不到。
- 返回值必须是完整合法的 JSON；解析失败时宿主报错，插件本身仍保持“就绪”。
- 宿主对同一个插件**串行调用**（一次只有一个 `invoke` 在跑），但插件实例是常驻的：跨调用的可变状态请自己加锁。
- 清单里的 `commands` 是白名单：宿主调用前检查，SDK 也会再检查一次；第一个参数 `command` 是权威命令名（Rust SDK 会用第一个参数覆盖 `payload.command`）。

补充：宿主当前的发现流程以 `plugin.json` 为准（读取、解析、校验后加载 DLL）。`gp_plugin_manifest` 是必须存在的导出符号，SDK 用它返回同一份清单；两边内容请保持一致，展示与路由以 `plugin.json` 为准。

## 五、JSON 契约

### 5.1 InvokeRequest（宿主 → 插件）

| 字段 | 类型 | 说明 |
|---|---|---|
| `api` | number | 恒为 `1`。解析后可忽略，但应当接受。 |
| `command` | string | 命令名，与 `gp_plugin_invoke` 的第一个参数相同。 |
| `document` | object \| null | `DocumentInfo`；未打开乐谱时为 `null`/省略。插件应返回“请先打开一个乐谱”这类失败而不是崩溃。 |
| `options` | 任意 JSON | 调用方附带的选项，默认 `null`。当前宿主传 `null`，可留作自定义参数。 |

### 5.2 DocumentInfo（乐谱只读投影）

| 字段 | 类型 | 说明 |
|---|---|---|
| `title` | string | 曲名。 |
| `artist` | string | 作者/艺人。 |
| `format` | string | 来源格式，如 `GPX`、`GPIF`。 |
| `path` | string | 打开时的文件路径（可能是相对路径）。 |
| `bars` | number | 小节数（整数 ≥ 0）。 |
| `tracks` | TrackInfo[] | 音轨列表，可能为空。 |
| `duration_sec` | number | 总时长（秒），宿主不知道时缺省为 `0`。 |
| `tempo_changes` | number | 速度变化/节拍器停止次数，缺省为 `0`。 |

### 5.3 TrackInfo（每条音轨）

| 字段 | 类型 | 说明 |
|---|---|---|
| `name` | string | 音轨名。 |
| `instrument` | string | 音色/乐器名。 |
| `program` | number \| null | General MIDI 音色号 0–127；未知时为 `null`。 |
| `drum` | bool | 是否打击乐轨。 |
| `note_count` | number | 音符数量。 |
| `pitch_min` / `pitch_max` | number \| null | MIDI 音高范围（半音），未知时为 `null`。 |
| `bend_count` | number | 推弦次数，缺省 `0`。 |
| `palm_mute_count` | number | 闷音次数，缺省 `0`。 |
| `hopo_count` | number | 击勾弦次数，缺省 `0`。 |
| `tap_count` | number | 点弦次数，缺省 `0`。 |
| `let_ring_count` | number | 延音次数，缺省 `0`。 |

### 5.4 InvokeResponse（插件 → 宿主）

| 字段 | 类型 | 说明 |
|---|---|---|
| `ok` | bool | 必填。`false` 表示这次调用失败。 |
| `error` | string \| null | `ok: false` 时的用户可见原因。宿主会把它显示成错误；`ok: true` 时忽略。 |
| `report` | Report \| null | `ok: true` 时展示的报告。缺失时按空报告处理。 |
| `data` | 任意 JSON | 机器可读结果，当前宿主不展示，保留给未来的宿主功能。 |

### 5.5 Report 与 Section

| 类型 | 字段 | 说明 |
|---|---|---|
| `Report` | `title` | 报告标题（会被截断到 400 字）。 |
| `Report` | `sections[]` | 章节列表，缺省 `[]`；最多渲染 32 节。 |
| `Section` | `heading` | 章节标题（截断到 400 字）。 |
| `Section` | `lines[]` | 纯文本行，缺省 `[]`；每节最多 200 行，每行最多 400 字。 |

### 5.6 最小请求示例

~~~json
{
  "api": 1,
  "command": "analyze",
  "document": {
    "title": "示例曲",
    "artist": "Demo Band",
    "format": "GPX",
    "path": "demo.gpx",
    "bars": 4,
    "tracks": [
      {
        "name": "主音吉他",
        "instrument": "Clean Guitar",
        "program": 27,
        "drum": false,
        "note_count": 32,
        "pitch_min": 40,
        "pitch_max": 76,
        "bend_count": 2,
        "palm_mute_count": 1,
        "hopo_count": 3,
        "tap_count": 0,
        "let_ring_count": 1
      }
    ],
    "duration_sec": 12.5,
    "tempo_changes": 1
  },
  "options": null
}
~~~

### 5.7 响应示例

成功（`examples/plugins/note-counter` 对该请求的真实返回）：

~~~json
{
  "ok": true,
  "error": null,
  "report": {
    "title": "示例曲 · 音符统计",
    "sections": [
      {
        "heading": "概览",
        "lines": [
          "Demo Band · GPX",
          "4 小节 · 1 轨 · 共 32 个音符",
          "技巧合计：推弦 2 · 闷音 1 · 击勾弦 3 · 点弦 0"
        ]
      },
      {
        "heading": "主音吉他",
        "lines": [
          "音符：32",
          "音域：40–76",
          "音色：Clean Guitar",
          "技巧：推弦 2 · 闷音 1 · 击勾弦 3 · 延音 1"
        ]
      }
    ]
  },
  "data": null
}
~~~

失败（用户可见的错误）：

~~~json
{ "ok": false, "error": "请先打开一个乐谱" }
~~~

注意：Rust 侧序列化会把未设置的 `error` / `report` / `data` 输出成 `null`，这是正常形态；宿主对缺省与 `null` 同等处理。字段名大小写敏感，未知字段被忽略；数字不要写成字符串。

## 六、Rust 快速开始

Rust 插件是最省事的方式：`gp-plugin-sdk` 负责四个 C 符号、JSON 序列化与 panic 捕获。

### 6.1 建 crate

~~~toml
# Cargo.toml
[package]
name = "gp-plugin-note-counter"
version = "0.1.0"
edition = "2021"

[lib]
name = "gp_note_counter"          # 产物：gp_note_counter.dll
crate-type = ["cdylib"]

[dependencies]
gp-plugin-sdk = { path = "E:/gp-studio/crates/gp-plugin-sdk" }
~~~

在本仓库内开发时，路径依赖写相对路径（如 `../../../crates/gp-plugin-sdk`），并把 crate 放进 workspace；独立仓库则用绝对路径或 git 依赖。

### 6.2 src/lib.rs（约 40 行，可直接编译）

~~~rust
use gp_plugin_sdk::{
    export_plugin, InvokeRequest, InvokeResponse, Plugin, PluginManifest, Report, ABI_VERSION,
};

struct NoteCounter;

impl Plugin for NoteCounter {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "studio.gp.note-counter".into(),
            name: "音符统计".into(),
            version: "0.1.0".into(),
            api: ABI_VERSION,
            library: "gp_note_counter.dll".into(),
            description: "统计每条音轨的音符数".into(),
            author: "GP Studio".into(),
            commands: vec!["analyze".into()],
        }
    }

    fn invoke(&self, req: &InvokeRequest) -> InvokeResponse {
        if req.command != "analyze" {
            return InvokeResponse::failure(format!("未知命令 {}", req.command));
        }
        let Some(doc) = req.document.as_ref() else {
            return InvokeResponse::failure("请先打开一个乐谱");
        };
        let total: usize = doc.tracks.iter().map(|t| t.note_count).sum();
        let tracks = doc
            .tracks
            .iter()
            .map(|t| format!("{}：{} 个音符", t.name, t.note_count))
            .collect::<Vec<_>>();
        let report = Report::new(format!("{} · 音符统计", doc.title))
            .section("概览", [format!("{} 轨 · 共 {} 个音符", doc.tracks.len(), total)])
            .section("音轨", tracks);
        InvokeResponse::report(report)
    }
}

export_plugin!(|| -> Box<dyn Plugin> { Box::new(NoteCounter) });
~~~

### 6.3 构建、安装、重扫

~~~powershell
$env:CARGO_HOME='E:\re-guitarpro\tools\rust\cargo'
$env:RUSTUP_HOME='E:\re-guitarpro\tools\rust\rustup'
$env:PATH='E:\tools\w64devkit\w64devkit\bin;' + $env:CARGO_HOME + '\bin;' + $env:PATH

cargo build --release --offline

# 安装：目录名随意，library 必须与实际文件名一致
$dir = 'plugins\my-note-counter'
New-Item -ItemType Directory -Path $dir -Force | Out-Null
Copy-Item target\release\gp_note_counter.dll $dir -Force
@{ id='studio.gp.note-counter'; name='音符统计'; version='0.1.0'; api=1;
   library='gp_note_counter.dll'; description='统计每条音轨的音符数';
   author='GP Studio'; commands=@('analyze') } |
  ConvertTo-Json -Depth 5 | Set-Content "$dir\plugin.json" -Encoding utf8NoBOM
~~~

然后在 GP Studio 里**重新扫描插件**（或重启程序）。手动覆盖 DLL 前先退出程序：Windows 会锁住已加载的 DLL；用 `scripts/build_plugins.ps1` 安装则不必，脚本会把被占用的旧 DLL 挪到临时目录再放新文件。

> 示例沿用了 `studio.gp.note-counter` 这个 id：如果仓库根 `plugins/` 里已经装了同名示例，请改成自己的 id（如 `studio.gp.my-counter`）再安装，避免两个目录声明同一个插件。

本仓库的两个完整示例见第十节；`examples/plugins/note-counter` 与本例同构，但报告更丰富。

## 七、C/C++ 快速开始

### 7.1 四个导出函数的骨架（C11，已用 w64devkit gcc 验证可编译、可调用）

~~~c
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define GP_EXPORT __declspec(dllexport)
#else
#define GP_EXPORT __attribute__((visibility("default")))
#endif

#define GP_ABI_VERSION 1u

GP_EXPORT uint32_t gp_plugin_abi_version(void) { return GP_ABI_VERSION; }

/* 清单：与 plugin.json 保持一致，常驻、只读、永不由宿主释放 */
static const char GP_MANIFEST[] =
    "{\"id\":\"studio.gp.c-hello\",\"name\":\"C 示例\",\"version\":\"0.1.0\","
    "\"api\":1,\"library\":\"gp_c_hello.dll\","
    "\"description\":\"最小 C 插件\",\"author\":\"you\","
    "\"commands\":[\"analyze\"]}";

GP_EXPORT const char *gp_plugin_manifest(void) { return GP_MANIFEST; }

GP_EXPORT char *gp_plugin_invoke(const char *command, const char *payload_json) {
  (void)payload_json;  /* 真实插件在这里解析 InvokeRequest */
  const char *json;
  if (command != NULL && strcmp(command, "analyze") == 0) {
    json = "{\"ok\":true,\"report\":{\"title\":\"C 示例\",\"sections\":"
           "[{\"heading\":\"概览\",\"lines\":[\"来自 C 插件的问候\"]}]}}";
  } else {
    json = "{\"ok\":false,\"error\":\"未知命令\"}";
  }
  size_t n = strlen(json) + 1;
  char *out = (char *)malloc(n);   /* 由插件分配，宿主用 free_string 释放 */
  if (out != NULL) memcpy(out, json, n);
  return out;
}

GP_EXPORT void gp_plugin_free_string(char *ptr) { free(ptr); }  /* free(NULL) 安全 */
~~~

编译（MinGW / w64devkit）：

~~~powershell
gcc -shared -O2 -o gp_c_hello.dll gp_c_hello.c
# MSVC：
cl /nologo /LD /O2 gp_c_hello.c /Fe:gp_c_hello.dll
~~~

### 7.2 字符串与内存管理

- `gp_plugin_invoke` 返回的缓冲区**必须由插件用 `malloc`/`new` 分配**，宿主读完会调用你的 `gp_plugin_free_string`；在 `free_string` 里用配套的释放函数（`free` / `delete[]`）释放，且必须能接受 `NULL`。
- `gp_plugin_manifest` 返回的指针由插件长期持有：静态字符串，或首次调用时分配并缓存的缓冲区；**不要**让宿主释放它。
- 返回值以 `\0` 结尾，内容必须是完整合法的 UTF-8 JSON。
- 手写 JSON 时注意转义：`"`、`\`、换行、以及音轨名里可能出现的任何特殊字符。少量固定文本可以手写，动态内容建议拼装后用成熟 JSON 库再输出（C 可用 cJSON/yyjson，C++ 可用 nlohmann/json）。
- C++ 用 `extern "C"` 包裹四个函数；`__declspec(dllexport)` 加在函数上即可，不要额外导出名字修饰后的符号。

## 八、Python 快速开始（ctypes，用于测试驱动）

Python 不适合作为 ABI 插件本体（要让 CPython 进程里的 `.pyd` 导出这四个 C 符号，还得管理解释器生命周期与 GIL），但非常适合做**测试驱动**：直接在命令行里验证插件是否满足契约。

~~~python
import ctypes, json

lib = ctypes.CDLL(r"E:\gp-studio\plugins\note-counter\gp_note_counter.dll")
lib.gp_plugin_abi_version.restype = ctypes.c_uint32
lib.gp_plugin_manifest.restype = ctypes.c_char_p
lib.gp_plugin_invoke.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
lib.gp_plugin_invoke.restype = ctypes.c_void_p
lib.gp_plugin_free_string.argtypes = [ctypes.c_void_p]

assert lib.gp_plugin_abi_version() == 1
print(json.loads(lib.gp_plugin_manifest().decode("utf-8"))["id"])

request = {
    "api": 1,
    "command": "analyze",
    "document": {
        "title": "示例曲", "artist": "Demo Band", "format": "GPX", "path": "demo.gpx",
        "bars": 4,
        "tracks": [{
            "name": "主音吉他", "instrument": "Clean Guitar", "program": 27,
            "drum": False, "note_count": 32, "pitch_min": 40, "pitch_max": 76,
            "bend_count": 2, "palm_mute_count": 1, "hopo_count": 3,
            "tap_count": 0, "let_ring_count": 1,
        }],
        "duration_sec": 12.5, "tempo_changes": 1,
    },
    "options": None,
}

payload = json.dumps(request, ensure_ascii=False).encode("utf-8")
ptr = lib.gp_plugin_invoke(b"analyze", payload)
if not ptr:
    raise RuntimeError("插件返回空指针")
try:
    text = ctypes.string_at(ptr).decode("utf-8")
finally:
    lib.gp_plugin_free_string(ptr)  # 必须释放，否则每次调用泄漏

response = json.loads(text)
assert response["ok"] is True
for section in response["report"]["sections"]:
    print(section["heading"])
    for line in section["lines"]:
        print("  " + line)
~~~

这类脚本适合放进 CI：加载 DLL、校验 ABI、跑一遍 `analyze`、断言 `ok` 与关键行，不需要启动图形界面。

## 九、调试、限制与排错

### 9.1 硬限制

| 限制 | 数值 | 后果 |
|---|---|---|
| 单次调用超时 | **2.5 秒** | 超时后插件在本会话被标记为**已停用**，不再被调用；超时那次的线程被弃置，仍可能在后台跑完。 |
| 响应大小 | **1 MiB**（1,048,576 字节） | 超限则报错并把插件标记为已停用。 |
| 报告节数 | 32 | 多余章节被丢弃。 |
| 每节行数 | 200 | 多余行被丢弃。 |
| 每行长度 | 400 字 | 超长被截断，末尾加 `…`；报告标题与节标题同样按 400 字截断。 |

### 9.2 行为说明

- **插件在宿主的工作线程里调用**（线程名 `gp-plugin-<id>`），不在 UI 线程：插件里不要碰界面、不要假设主线程上下文；单次调用必须在 2.5 秒内返回。
- **不要在 `invoke` 里做长 IO**：读大文件、访问网络、等待用户输入都会触发超时；需要预热的数据请放在首次调用前的轻量初始化，或改为快速失败。
- **插件只能读 `DocumentInfo`**：它是一份只读投影（统计与元数据），没有修改乐谱、播放控制或界面能力。需要更多数据的场景请向宿主提需求，而不是尝试访问宿主内部结构。
- **Rust panic 会被捕获**，转换成 `{"ok":false,"error":"插件内部 panic"}`；原始 panic 消息会丢失，所以业务错误请显式 `return InvokeResponse::failure(...)`，不要依赖 panic 报错。
- **C/C++ 的崩溃（段错误、未捕获的 C++ 异常）会直接终止宿主进程**：插件与宿主同进程、无沙箱隔离，只安装可信插件。
- **失败与停用的区别**：返回 `ok: false` 或非法 JSON 只是本次调用报错，插件仍可用；超时、响应超限、`invoke` 返回空指针或调用线程异常会把插件标记为**已停用**（本次会话不再调用，重扫/重启后恢复）。

### 9.3 在界面里运行

- 左侧栏的「插件」区域列出扫描到的插件，标题右侧的「重新扫描」等价于重新扫描两个插件根目录。
- 每个插件显示名称、版本与状态（`就绪` / `不可用` / `已停用`），状态文字悬停可看到具体原因。
- 就绪的插件为每个命令显示一个按钮（`analyze` 显示为「分析」）；没打开乐谱时按钮不可点。
- 运行失败时红色错误行显示在插件列表下方；成功时报告在浮动窗口里展示。

### 9.4 排错清单

| 现象 | 常见原因 | 处理 |
|---|---|---|
| 列表里根本没有这个插件 | 目录不是 `plugins/` 的一级子目录；文件散放在根下 | 确认 `plugins/<目录>/plugin.json` 结构；两个插件根目录都会被扫描，同 id 时 exe 同级优先。 |
| 状态“不可用：`plugin.json` 解析失败” | JSON 语法错误、BOM、编码不是 UTF-8 | 用 `Get-Content plugin.json -Raw \| ConvertFrom-Json` 自检，另存为 UTF-8 无 BOM。 |
| 状态“不可用：id 只能包含…” | `id` 里有空格或中文 | 改成字母数字与 `.` `-` `_`，≤96 字符。 |
| 状态“不可用：插件 ABI x 与宿主 1 不一致” | 清单 `api` 或 `gp_plugin_abi_version()` 不是 1 | 两侧都改成 1。 |
| 状态“不可用：加载 … 失败” | `library` 文件名不匹配、位数不对、缺依赖 DLL | 核对文件名与位数；把依赖 DLL 放到插件目录。 |
| 状态“不可用：缺少 gp_plugin_invoke” | 符号没导出（C++ 未 `extern "C"`，或用 `.def` 时漏写） | 用 `dumpbin /exports` 或 `nm -D` 检查导出名是否恰好是四个 `gp_plugin_*`。 |
| 调用后状态“已停用：超过 2500 ms 未返回” | `invoke` 阻塞（IO、锁、死循环） | 去掉阻塞操作；重扫或重启恢复。 |
| 界面提示“插件响应不是合法 JSON” | 返回了非 UTF-8、未 NUL 结尾或半截 JSON | 用 Python 驱动脚本抓取原始返回文本对照。 |

## 十、参考实现

仓库里的两个示例插件都已接入构建（`scripts/build_plugins.ps1`）并安装到 `plugins/`：

| 插件 | id | 动态库 | 命令 | 内容 |
|---|---|---|---|---|
| `examples/plugins/note-counter` | `studio.gp.note-counter` | `gp_note_counter.dll` | `analyze` | 逐轨统计音符数、音域与推弦/闷音/击勾弦/点弦/延音次数，汇总成概览 + 每轨一节。 |
| `examples/plugins/practice-plan` | `studio.gp.practice-plan` | `gp_practice_plan.dll` | `analyze` | 由技巧分布与音域跨度生成练习建议和分段计划，演示“插件之间互不依赖”。 |

构建并安装：

~~~powershell
pwsh -NoProfile -File scripts\build_plugins.ps1            # 构建 + 安装到仓库根 plugins/
pwsh -NoProfile -File scripts\build_plugins.ps1 -NoBuild   # 只用 target\release 里已有的 DLL
pwsh -NoProfile -File scripts\build_plugins.ps1 -Dest D:\gp-plugins   # 安装到其它目录
~~~

这些示例同时也是最好的模板：复制 `examples/plugins/note-counter`，改 `id`、`name`、`library` 与报告内容，就能得到自己的插件。
