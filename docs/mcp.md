# GP Studio 与智能体

Windows 便携包包含桌面程序 GPStudio.exe 和本地 [MCP stdio](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 服务 gp-studio-mcp.exe。完整解压并保留同目录的 DLL。无需 Python 或 Node.js。

## 连接

1. 在 GP Studio 打开乐谱，进入「设置 → 智能体 MCP」，点击「启用本次连接」。也可以在首页启用后让智能体新建空白谱。
2. 在此页点击「复制 Codex 配置」，将内容合并到 [Codex 的 config.toml](https://developers.openai.com/codex/mcp/)。使用 mcpServers 格式的客户端可点「复制 JSON 配置」，将 gp-studio 条目合并到现有配置。也可以手动选择 stdio，命令填写此页显示的 gp-studio-mcp.exe 完整路径，无参数。移动程序后需更新路径。
3. 让客户端重新加载 MCP 配置，调用 studio_status 查看标题和权限。工具列表可离线获取，实际调用需要桌面端已启用连接。
4. 默认只读。需要写入时勾选「允许修改设置、控制播放与编辑乐谱」。完成后点击「断开连接」。每次启动都要重新启用。

只连接可信的本机客户端。适配器和桌面程序须在同一个 Windows 用户下运行。桌面端在 127.0.0.1 使用临时端口，连接凭据保存在当前用户的 %LOCALAPPDATA%/GPStudio/mcp-session.json。同一用户的其他程序也能读取凭据并获得当前权限。不要分享该文件。智能体可能将乐谱内容发送到它使用的模型服务。一次连接一个桌面窗口，可供多个客户端依次调用。

## 可直接交给智能体的任务

- 检查当前主吉他第 1 至 8 小节，列出时值不满和超出的地方，先不要修改。
- 将播放速度调到 80%，打开节拍器并将节拍器音量设为 60%，保持总音量不变。
- 将第一轨切换到五线谱和 TAB 双谱，打开和弦识别与横按图。
- 撤销最近一次谱面编辑，重新读取小节核对。

## 工具

| 工具 | 用途 |
| --- | --- |
| studio_status | 当前乐谱、版本 revision、读写权限、音轨、调弦、播放和设置 |
| read_measures | 读取指定轨道和声部的 1 至 8 小节，含音符、指法、时值和节拍检查 |
| set_settings | 按字段调整播放、扫弦开关、缩放、跟随、和弦显示、智能混音和吉他音色 |
| set_track | 音量、声像、静音、独奏、激活音轨、弦乐谱面模式和空弦调弦 |
| transport | 播放、暂停、按秒定位 |
| new_score | 新建空白 GP8，存在未保存编辑时拒绝切换 |
| edit_tab | 编辑 GP8 或 GPIF 弦乐轨的品位、左右手指法、闷音、点弦、推弦、添加或解除延音线、休止、时值、歌词、文本、速度，插删节拍位置与小节 |
| import_score | 用结构化 JSON 新建多轨吉他、贝斯谱 |
| batch_edit | 按顺序执行多项 edit_tab 操作，整批撤销或重做 |
| replace_measures | 替换指定音轨、声部的连续小节 |
| open_score | 按绝对路径打开本机 .gp 或 .gpif |
| save_score | 按绝对路径另存为同格式新文件 |
| history | 撤销、重做。与手动操作共享历史记录 |
| save_copy | 弹出保存窗口，由用户指定新文件，拒绝覆盖已有文件 |

音轨、声部、小节、节拍位置和弦号均从 1 开始。beat 是该声部内的事件序号，包含休止符。默认声部为 1，读取第一谱表。1 弦为最高音弦，tuning 按低到高排列。时值单位为四分音符。左右手指法 P、I、M、A、C 对应拇指至小指，空字符串清除。duration 使用分母与附点数指定时值，会清除原连音比例。insert_rest 与 insert_bar 在目标之后插入。

先读取版本，再用同一 revision 调用需要版本的工具。每次 edit_tab 提交一个可撤销操作，等编辑完成后再使用返回的新版本。遇到版本过期、超时或断线，先回读当前状态和目标小节，切勿直接重试写入。断开不会撤销已开始的操作。乐谱需另存，设置沿用桌面端的持久化规则。允许修改后，客户端能按路径打开和另存乐谱，无需文件选择对话框。只向可信的客户端授权。

## 调弦与延音线

先用 `studio_status` 查看目标音轨的 `tuning` 和当前 `revision`。以下示例中的版本号每次都要换成上一次调用返回的新值。

**调弦**　调用 `set_track`，只传版本、轨号和整组空弦 MIDI 音高。按从低音弦到高音弦的顺序填写，六弦吉他即第 6 弦到第 1 弦。取值 0–127，不含变调夹。弦数保持不变，已写音符保留弦号和品位，实际音高和五线谱随之调整。调弦单独提交，不能与音量等设置混用。以下为六弦吉他 Drop D。

```json
{"revision":"当前版本","track":1,"tuning":[38,45,50,55,59,64]}
```

**延音线**　调用 `edit_tab`，指定起点。下一节拍位置必须在同一声部、同一弦上已有相同品位和音高的音符，可以跨小节，不能跳过休止。和弦逐弦操作。连续延音时依次连接相邻两音，解除时把动作换成 `untie`，只断开指定的一段。`ring` 表示让弦自然振动，与延音线不同。

```json
{"revision":"当前版本","action":"tie","track":1,"measure":1,"voice":1,"beat":4,"string":6}
```

用 `read_measures` 核对前音的 `tie_out`、后音的 `tie_in` 以及 `midi`。两项操作都支持 `history` 撤销和重做，使用 `save_copy` 另存。

## 整谱导入与批量编辑

先用 `studio_status` 确认 `write` 为 true，将示例中的版本号替换为最新的 `revision`。每次请求只在最外层填写一次版本号。单次请求上限 8 MiB。

### import_score

以下示例新建一小节练习谱。导入后可直接播放、编辑，尚未写入磁盘。当前窗口有未保存的编辑时，先保存再导入。

```json
{
  "revision": "当前版本",
  "title": "双音练习",
  "bpm": 90,
  "numerator": 4,
  "denominator": 4,
  "tracks": [{
    "name": "Guitar",
    "program": 27,
    "tuning": [40, 45, 50, 55, 59, 64],
    "measures": [{"beats": [
      {"denominator": 2, "notes": [{"string": 1, "fret": 3}, {"string": 2, "fret": 3}]},
      {"denominator": 2, "notes": []}
    ]}]
  }]
}
```

- 可传 1–16 条音轨，每轨使用第一声部。各轨小节数相同，每轨最多 2048 小节，每小节最多 128 拍位。全谱合计最多 32768 个音符或休止符。默认 4/4 拍、120 BPM。
- 六弦吉他的 MIDI 音色号为 24–30，七弦为 27–30，四弦或五弦贝斯为 33、34。用 `tuning` 从低到高给出空弦 MIDI 音高。省略调弦时吉他为六弦，贝斯为四弦。
- 每个拍位用 `denominator` 指定音符分母，支持 1、2、4、8、16、32、64。`dots` 为 0–2，`tuplet` 为实际个数和占用个数，例如 [3, 2]。可填写 `text`、`lyrics` 和大写力度 `dynamic`。
- 同拍的音符放进同一个 `notes` 数组，空数组表示休止。每音必填 `string` 和 `fret`。可选 `left`、`right`、`muted`、`palm`、`ring`、`tap`、`hopo`、`vibrato`、`short` 和 `tie`。延音线在起音设置 `tie` 为 true，下一拍须有同弦同品音符。
- `slide` 用 1、2、4、8、16、32 分别表示换把滑音、连奏滑音、向下滑出、向上滑出、从下方滑入、从上方滑入。`bend` 依次写起始、中间、结束三个推弦高度，50 为半音，100 为全音，[0, 100, 0] 表示全音推弦后回落。

### replace_measures

从指定小节开始，按数组长度替换连续小节。沿用上述拍位格式，默认第一声部。不能越过谱尾，跨小节延音线的两端都要包含在替换范围内。

```json
{"revision":"当前版本","track":1,"voice":1,"measure":1,"measures":[{"beats":[{"denominator":1,"notes":[]}]}]}
```

### batch_edit

一次提交 1–256 项 `edit_tab` 操作。每项按之前操作生效后的位置编号。任何一项失败时整批不提交。成功后可用一次 `history` 撤销整批操作或整个小节替换。长段落请使用 `replace_measures`。

```json
{"revision":"当前版本","operations":[{"action":"insert_bar","track":1,"measure":1},{"action":"put","track":1,"measure":2,"beat":1,"string":1,"fret":5}]}
```

### save_score 与 open_score

两个工具使用同样的参数。保存时目录须存在，文件名须是新名称，保留原扩展名。新建或导入的谱用 .gp。打开时文件须存在，当前窗口不能有未保存的编辑。仍可使用 `save_copy` 在桌面窗口手动选择保存位置。

```json
{"revision":"当前版本","path":"E:/Scores/practice.gp"}
```
