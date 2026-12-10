# Mitt 图片落地器（proxelar 二开 · 单 exe）

基于 [proxelar](https://github.com/emanuele-em/proxelar) 的代理内核 `proxyapi` 二次开发。
**一个 exe = 界面 + 代理 + 存图 + 清理**，没有子进程、没有 WebSocket、没有 token、没有 JSON 数组序列化。

## 和旧方案（mitt-gui）的区别

| | 旧方案 mitt-gui | 本方案 mitt-app |
|---|---|---|
| 进程 | GUI + proxelar.exe 两个进程 | **单进程单 exe** |
| 通信 | GUI 拉子进程、抓 token、连 ws | 进程内 mpsc 事件通道 |
| 图片 body | ws 的 JSON 字节数组 `[137,80,...]` | `&Bytes` 零拷贝直接写盘 |
| 内存清理 | `DELETE /api/v1/flows` 有竞态 | 进程内直接 `recorder.clear()` |
| 依赖 | 需外部 proxelar.exe | path 依赖编进同一个 exe |

## 构建 / 运行

```bat
start.bat
```

首次会联网拉依赖并编译。也可手动：

```bat
cargo build --release
.\target\release\mitt-app.exe
```

当前阶段请先用 debug 版验证：

```bat
cargo build
.\target\debug\mitt-app.exe
```

后端自检（不进 GUI，验证 CA、存图、事件唤醒、启动/停止全链路）：

```bat
.\target\debug\mitt-app.exe --selftest
```

> Windows 下 exe 使用 GUI 子系统，双击运行**不会**出现命令行黑窗口；`--selftest` 从终端运行时会自动挂回父控制台输出日志。

## 前置：CA 证书

第一次以 MITM 模式启动前，需要 CA 证书。两种方式：

1. **自动生成**：`ca_dir` 指向空目录也能启动，`proxyapi` 会自己生成 `proxelar-ca.pem` / `.key`。
2. **用 step-cli 自签**（沿用你之前的方案）：把 `ca.crt` 命名为 `proxelar-ca.pem`，私钥必须转成 PKCS#8：
   ```bat
   openssl pkcs8 -topk8 -nocrypt -in ca.key -out proxelar-ca.key
   ```
   然后装成受信任根证书。

## 界面（CPUI，三页签）

- **流量**：表格列（# / 时间(毫秒) / 方法 / Host / 路径 / 状态 / 类型 / 大小 / 规则 / 存），每列可点表头排序；序号 0..127 循环；"清屏"只清界面缓存。
  - 下方详情区：表格与详情之间是可鼠标拖动的分隔条，像素值就是「下方面板的高度」，与「详情设置」里的高度输入共用同一个值（默认 300px）。Request 用 tab 分 Header / Body；Response 用 tab 分 Header / Body / Decompress body / JSON / **ImageView**。Decompress body 按 `content-encoding`（gzip/deflate/br/zstd）解压后显示；JSON tab 漂亮格式化；ImageView 直接预览抓取到的图片（PNG/JPEG/WebP，限 8MB，按选中行缓存）。body 为空显示「<请求体为空>/<响应体为空>」，二进制流显示「<二进制流，未抓取文本>」，二者可区分。
  - 详情卡片带边框与背景色；Req/Res 宽度由「Req/Res 分割比」决定（Req 占宽比例，默认 0.5），长文本不会把另一侧挤没，纵向/横向滚动条按内容溢出自动显示。Header/Body/Decompress/JSON 文本均可选中：拖拽选择、双击选词、三击全选，Ctrl+C 或右键菜单复制，像 Burp Suite 一样查看。标题栏右上角「详情设置」「▾ 收起」；收起后点流量行恢复。**已移除双击弹出的流量详情框**，只保留下方内联详情区。
  - 「详情设置」弹窗：Req/Res body 摘要上限（KB，默认 2048）+ 详情面板高度（px）+ Req/Res 分割比（0.05–0.95）+ 长文本超出方式单选（按窗口换行 / 横向滚动条）。body 上限写回 `config.json` 的 `body_limits` 并热更新引擎；修改对新抓流量生效，已缓存行仍按旧截断内容显示。
  - 工具条快速过滤（`saved:yes` / host / path / 方法），工具条上的「清除着色」只关颜色不清除条件。「查询」按钮打开 Fiddler 风格弹窗：关键字命中着色（颜色可用拾色器自定义，含黄/红/绿/蓝/紫预设）、搜索范围 Header/Req/Res 多选、可排除二进制流、可只看命中行。弹窗内「清除」重置全部查询条件（弹窗内已移除「清除着色」按钮）。
  - 「不搜索二进制流」判定由三项特征组成：MIME 主类型前缀、MIME 包含关键字、URL 扩展名。弹窗内该复选框旁有「默认」按钮，可把三项恢复为内置默认值；三项均为可编辑文本框（逗号/分号分隔），改完点「应用」即写回 `config.json` 的 `binary` 段并热更新引擎，无需重启。命中的行不计入查询结果，且其请求/响应体不保存文本摘要。这是基于声明类型与扩展名的启发式判断，不靠内容嗅探，改扩展名或省略扩展名的资源可能漏判。
- **规则**：指标卡（已保存 / 规则命中 / 最后保存）+ 可排序规则表格（序号 / 启用 / 名称 / 命中 / 匹配条件 / 保存目录）；「新建」「删除」按钮操作，双击行弹出规则编辑框。
  - 匹配：Host（可模糊）、URL 前缀/后缀/包含，每项独立勾选，规则内 AND、规则间 OR。
  - 保存：目录、上层路径作文件夹、Host 作文件夹、原始文件名、文件夹名/文件名清洗、重名处理（后缀/跳过/覆盖，单选）、最小字节数（可在编辑弹窗里改）。
- **日志**：最近保存 100 条 + 上次清理时间 / 清理次数。

**设置**弹窗：
- 代理：模式（forward/reverse/socks5）、监听地址端口、CA 目录（旁有「验证」按钮：检查证书/私钥是否存在、格式是否为 PKCS#8、二者是否配对，只在临时目录校验，不改真实证书）、上游代理+认证+TLS 信任策略、body 上限。
- 清理：后台会话自动清理开关 + 间隔（秒）、界面流量缓存上限（条数）。

## 两套清理（概念已分离）

- **后台会话清理**：清的是 `proxyapi` 的 `SessionRecorder`（内存里的流量留档），按设置里的间隔自动执行。只影响内存，不影响已落盘图片。进程内 `clear()`，无竞态。
- **界面数据清理**：流量页的"清屏"按钮，只清 CPUI 界面里的流量表，不动代理。

## 配置

`config.json` 由人编辑（界面"保存"也会写它）；`mitt-state.json` 由程序写（命中计数、最近保存、清理统计）。

`--selftest` 端到端验证：gzip 解压 + JSON 格式化 → CA 验证 → 代理抓 1×1 PNG（并捕获图片字节供 ImageView）→ 规则命中 → 落盘 `gallery/photo.png`（字节与原图一致）→ 事件唤醒计数 → Stopped 事件与线程退出。
