# 嵌入式多设备 AI-First 调试与频谱工作台（EmbeddedBench）— v1.0 终版封板蓝图

本文档作为新项目的唯一权威架构蓝图（Single Source of Truth，**v1.0 终版契约冻结基线**），锁定全部模块边界、数据契约、数学公式、并发互斥规则、AI 广角原语、可插拔外部采集适配与可判定验收门禁，用于约束后续 Coding Agent 分阶段实现不发生架构漂移或返工。

## 一、产品定位、七条架构铁律与显式非目标

### 1. 产品定位
一个 **Linux 优先、以 AI 主动调用为核心** 的嵌入式多设备实时调试与高阶频谱分析工作台：
- **Headless Rust 内核（Daemon + MCP + `emb` CLI）是一等公民**：常驻后台持续录制多设备数据到内存环与列式存储，向 Coding Agent 提供**零门槛、毫秒级、跨模态广角原语**。单一常驻 Daemon 面向 GPUI 与 AI 客户端独占管理串口与探针，**两者可同时共享同一套实时流，消灭“人开了上位机 AI 就连不上”的资源冲突**（需要让渡给外部 IDE 时通过 `release_probe` 显式释放）。
- **GPUI（`gpui-component`）是克制的薄可视化驾驶舱**：严格只做人类比 AI 强、且直接反哺 AI 的三件事——① 插线认领与写手动备注（给 AI 画物理接线图）；② 盯实时多通道曲线/频谱并用鼠标框选异常区段打标（给 AI 指认犯罪现场时间窗）；③ 会话级写入授权与一键人工接管锁。

### 2. 七条不可违背的架构铁律（Invariants）
1. **内核单源事实**：GPUI 不得持有串口/探针句柄、连接状态机、解码器、DSP 引擎或写库逻辑；关闭或重启 GPUI 窗口不得中断后台多设备录制与 AI 调试会话。
2. **只读广播、写入串行、长事务读写互斥**：常规接收流采用多订阅者广播（UI、落盘、AI 互不阻塞）；所有写操作强制经过设备级单串行事务队列；秒级长事务（如 SWD 烧录/复位）必须同步挂起同探针的 `rtt_swd` 读通道并在 `gaps` 记断层。
3. **实时渲染绝不查数据库**：GPUI 实时曲线与终端只读内存环形缓冲（由内核按需节流推送视口降采样帧）；SQLite/Parquet/DuckDB 仅用于持久化、历史回放与分析查询。
4. **分片不可变 ≠ 不可整片淘汰**：已落盘的 Parquet 分片严禁原地修改（逻辑轨时间对齐仅更新 `meta.sqlite` 对齐参数）；但 `ring` 模式下达到磁盘水位时允许整片删除最旧分片并原子更新 `segment_index`。
5. **频谱诚实原则**：严禁把无硬件时间戳的轮询流（如 `VOFA+ JustFloat`、`microlink_repl`）假装成均匀高采样率流直接出漂亮主峰。配置仅声明 `nominal_hz`，必须实测 `effective_hz`、`jitter_p95_us` 与 `dropped_gaps` 并在 `SamplingQuality` 中以结构化 `reason_code` 诚实标注；抖动超阈值时仅出告警或显式重采样。
6. **零摩擦 AI 原语与 Token 预算**：仅保留 5 个高杠杆原语，核心观测原语必须**支持零参数调用**、默认返回 `< 1.5 KB` 的异常优先结构化摘要（遵循固定按设备配额与截断优先级），禁止向 LLM 倾倒未折叠心跳或原始高频数组。
7. **单核双投影（人看结构，AI 看广角）**：严禁让 MCP / CLI 镜像 GPUI 的页面结构、当前 Tab、勾选通道或缩放视口。GPUI 把扁平事实切分为 5 个安静视角保护人类注意力；MCP / CLI 横向拉平跨所有设备与模态一次输出全局快照。人机仅通过两个共享锚点接力：**设备手动备注（空间锚点）** 与 **波形框选 `annotation`（时间锚点）**。

### 3. 显式非目标（Non-Goals）
- **不做 Modbus**：拆分到独立项目（工具 B）。工具 A 与工具 B **仅共享 Parquet Schema 规范，严禁双进程并发写入同一个 `.spt/` 目录的 `meta.sqlite`**（允许只读打开历史 `.spt` 目录）。
- **不做脱机量产烧录与 FLM 管理**：不承接脱机烧录脚本、量产工位与 YModem IAP。
- **不做原生逻辑分析仪 C 驱动与协议解码器生态**：不在 Rust 内 FFI 链接 `libsigrok`、不自研 USB 固件上传或 SPI/I2C/CAN 解码器；统一通过**离线 `.vcd`/`.csv` 导入 + 可插拔外部 CLI 后端 `LogicCaptureBackend`**（首版实现 `SigrokCliBackend`，可扩展 `u3logicanalyzer-cli` 等外部子进程，零 C FFI、零驱动维护）补齐物理总线视角。
- **不在 GPUI 内嵌聊天框**：AI 通过外部 Coding Agent（SourceHarness / Claude Code 等）调用 `emb` CLI 或连接 MCP Server 协作。
- **不做本地 Windows 打包**：开发、测试与发布严格以 Linux（Arch/Omarchy、Wayland/Hyprland）为准。

## 二、Rust Workspace 结构与依赖边界

Workspace 采用严格单向无环依赖（DAG），严禁下层反向依赖上层：

| Crate | 职责边界 | 允许依赖 | 严禁包含 |
| :--- | :--- | :--- | :--- |
| `crates/core-model` | 统一数据类型、Trait、`ObserveSummary` 摘要与截断契约、`StateSnapshot`/`state_rev`、结构化错误响应与 `ErrorCode`、配置 Schema、相对时间戳、带锚点对齐公式、`.elf/.map` 符号摘要模型 | 标准库、`serde`、`object`（符号表地址与字节宽度校验） | 任何 I/O、硬件驱动、SQL、UI |
| `crates/transport` | 多串口驱动（`by-id`/`by-path`、重连、DTR/RTS）、双 COM 口 DAPLink 聚合与 MicroLink REPL 预设、`probe-rs`（RTT + 烧录/复位 + 长事务读写互斥）、`pty` 伪串口测试桩 | `core-model`、`serialport`、`probe-rs`、`tokio` | 协议解码、存储、UI |
| `crates/pipeline` | 分帧器、解码器（CSV/KV/JSON/**VOFA+ JustFloat & FireWater**/COBS）、写事务队列、会话级分级授权与人工接管锁、到达间隔/抖动统计、异常检测与心跳折叠 | `core-model`、`transport` | 数据库引擎、UI |
| `crates/dsp` | 高阶频谱（PSD/STFT/基频与谐波/THD/SNR/SINAD/ENOB/数字滤波）、自动主峰异常提取与 `SamplingQuality` 判定 | `core-model`、`rustfft` | 硬件 I/O、数据库、UI |
| `crates/storage` | `.spt/` 目录包、`meta.sqlite` WAL（含 `action_log`）、`hot_tail.bin`（`segment_seq + crc32` 幂等恢复）、Parquet 切分与 `ring` 整片淘汰、MinMax 金字塔、`.vcd`/`.csv` 导入、动态链接 `libduckdb` 只读联查 | `core-model`、`rusqlite`、`arrow`/`parquet`、`vcd`、`duckdb`（系统动态库） | 硬件驱动、UI |
| `crates/daemon` | 常驻无头主程序：编排核心 crate、可插拔 `LogicCaptureBackend` 子进程适配器，提供 5 原语 MCP Server（stdio）、`emb` CLI 与 IPC（默认仅 Unix Socket） | 除 `gpui-app` 外全部 crate | `gpui` / `gpui-component` |
| `crates/gpui-app` | 克制的薄壳驾驶舱：五视角主导航、两栏主从设备树、节流推送波形/基础频谱、框选打标、授权门控 | `core-model`、IPC client、`gpui`、`gpui-component` | 直接操作串口/探针/SQLite 写库 |

### 关键 Crate 与部署策略
- **探针与串口**：`probe-rs`、`serialport` + `nix`/`udev`（解析 `by-id`、`by-path`、`bInterfaceNumber` 与接口描述字）。
- **符号解析**：`object`（轻量纯 Rust 查 ELF 符号地址与字节长度，不引入重型 `gimli` DWARF，变量类型由配置显式声明并做字节宽度校验）。
- **存储与 DuckDB**：`rusqlite`、`arrow` + `parquet`、`vcd`；`duckdb` 在 Linux 默认动态链接系统 `libduckdb.so`。**不依赖 DuckDB 运行时联网拉取 `sqlite` 扩展**——由 `daemon` 在执行 `bench_sql` 前把 `meta.sqlite` 中的 `devices` 对齐参数与 `digital_signal_map` 直接作为内存 CTE/视图注入 DuckDB。
- **频谱与前端**：`rustfft` + 纯 Rust biquad 滤波；`gpui` + `gpui-component`。

## 三、三层设备模型与 Stage 0 冻结契约

### 1. 语义化工作区配置（`workspace.toml`）
设备按 **物理 USB 线缆 → 独立可开关子端口 → 统一数据流** 建模，别名与手动备注直接注入 AI 上下文：

```toml
[recording]
mode = "ring"                 # "ring"（落盘 Parquet + 超水位整片淘汰）或 "full"（全量 + 磁盘底线停录）
ram_ring_minutes = 5          # 内存环常驻时长（供实时渲染与 <100ms observe 回溯）
ring_max_minutes = 30         # 磁盘 Parquet 保留时长上限（仅 ring 模式生效）
ring_max_gb = 4.0             # 磁盘 Parquet 容量上限（仅 ring 模式生效）
disk_free_floor_gb = 5.0      # 剩余磁盘空间硬底线

[[device]]
id = "main_mcu"
alias = "FOC 电机主控板"
role = "主控"
note = "单根 DAPLink 接核心板 J2；if00 为调试串口，if02 为 MicroLink 虚拟复用口；拉低 RTS 会复位。"
bind = { usb_serial = "0700000148291a" }   # 无 SN 设备自动降级为 { by_path = "pci-...-usb-0:1.2:1.0" }
chip = "auto"                              # probe-rs 自动读 DPIDR/ROM Table，可手动覆盖
elf_path = "./build/foc_h743.elf"          # 可选：解析 _SEGGER_RTT 与变量地址（object 校验字节宽度）

[[device.ports]]
port_id = "uart"
interface_num = "if00"
kind = "uart"
baud = 115200
framing = { mode = "idle_timeout", idle_ms = 20 }
dtr_init = "low"
rts_init = "low"
parser = "raw_text"                        # raw_text / kv / csv / vofa_justfloat / vofa_firewater / cobs

[[device.ports]]
port_id = "rtt"
interface_num = "if02"
kind = "microlink_repl"                    # rtt_vcp | microlink_repl | rtt_swd
auto_init_mode = "vofa_watch"              # rtt_start | vofa_watch
parser = "vofa_justfloat"
nominal_hz = 10000.0                       # 仅作名义参考；运行时实测 effective_hz 与 jitter_p95_us
watch_symbols = [                          # 显式声明类型，object 查地址并校验 size 一致
  { name = "g_adc_raw", type = "f32" },
  { name = "g_curr_q",  type = "f32" }
]
```

### 2. 核心统一数据结构与冻结契约（`crates/core-model`）
- **时间戳基准**：所有会话内记录的 `ts_ns: i64` 统一采用**相对 `session_start_ns` 的单调纳秒偏移**（`f64` 53 位尾数在 `1e13 ns` 跨度下舍入误差仅约 `1e-3 ns`，远低于微秒级对齐需求）。
- **`EndpointId`**：逻辑设备与端口唯一键（如 `main_mcu.uart`、`main_mcu.rtt.up1`、`imported.saleae_01`）。
- **`UniformBlock`**：仅用于 MCU 硬件定周期 DMA/RTT 块 `{ endpoint_id, channel_id, start_ts_ns, nominal_hz, samples: Vec<f32>, gap_before: bool }`。
- **`SamplePoint`**：稀疏或主机收包计时数值点（含 `VOFA+ JustFloat` / `microlink_repl` 实测到达时间戳）`{ endpoint_id, channel_id, ts_ns, value: f64, flags: u32 }`。
- **`RawEvent`**：原始帧与文本日志 `{ endpoint_id, ts_ns, dir: Tx | Rx, payload: Bytes, flags: u32 }`。
- **`DigitalEdge`**：数字跳变点 `{ endpoint_id, bank_id: u8, ts_ns, mask: u64 }`；配合 `meta.sqlite` 的 `digital_signal_map(device_id, bank_id, bit_index, signal_name)` 严格映射，单 `bank_id` 上限 64 路（超出自动分 bank 或报 `DIGITAL_BANK_OVERFLOW`）。
- **`SamplingQuality`**：`{ is_uniform: bool, nominal_hz: Option<f64>, effective_hz: f64, jitter_p95_us: f64, dropped_gaps: u32, max_allowed_gaps: u32, resampled: bool, warnings: Vec<QualityWarning> }`，其中 `QualityWarning { reason_code: String, suggested_action: String }`（如 `HIGH_JITTER` / `DIRTY_FRAME_DROPPED` / `NON_UNIFORM_STREAM`），供 Agent 直接按码分支决策。
- **`ObserveSummary` 与截断契约**：冻结顶层返回结构体 `{ state_rev, focus_window, devices: Vec<DeviceSummary>, spectral_hints: Option<...>, digital_edges: Option<...>, truncated: bool }`（`spectral_hints` Stage 3 挂载，`digital_edges` Stage 5 挂载）。总输出触达 `1.5 KB` 预算时执行**按在线设备均分底线配额 + 固定截断优先级**：**错误与突变点 > 设备备注与未处理 `annotation` > 折叠心跳后的常规日志**（具体突变点检测的窗口/阈值参数在 Stage 1 真机实测调优，不在 Stage 0 僵化写死）。
- **`StateSnapshot`**：`{ state_rev: u64, workspace_path: String, human_lock: bool, ports: Vec<{ endpoint_id, actual_state, admin_intent }> }`，供 GPUI 渲染与 Agent 排查被拒原因。
- **结构化错误响应与冻结 `ErrorCode`**：所有失败统一返回 `{ code: ErrorCode, detail: String, recovery_hint: String }`；`ErrorCode` 冻结为 `LOCKED_BY_HUMAN`、`PAUSED_BY_HUMAN`、`GRANT_REQUIRED`、`GRANT_EXPIRED`、`PROBE_BUSY`、`BACKPRESSURE_DROPPED`、`SYMBOL_SIZE_MISMATCH`、`DIGITAL_BANK_OVERFLOW`、`WORKSPACE_NOT_FOUND`。

## 四、并发调度、硬件边界与安全边界

### 1. 多设备并发、背压与长事务互斥
- 每个物理端口独立 Worker 写入有界内存通道：一路进常驻内存环（供实时渲染与 `< 100ms` 观测），一路进异步顺序写 `hot_tail.bin`。背压触发时按端口递增 `dropped_bytes`/`dropped_frames`、写 `gaps` 表并返回 `BACKPRESSURE_DROPPED`。
- **双 COM 口 DAPLink / MicroLink 聚合**：通过 `udev`/`sysfs` 将同 `iSerial` 的多个 `/dev/ttyACM*` 与 `CMSIS-DAP` 自动聚合到一台物理设备，支持 `rtt_vcp`（不占 SWD）、`microlink_repl`（`>>>` 自动下发 `RTTView.start`/`vofa.send`）与 `rtt_swd`（`probe-rs` 多通道）。
- **烧录长事务互斥与 `.elf` 地址热重载**：执行 `bench_act(flash)` 时，设备锁同时挂起同探针的 `rtt_swd` 读与写队列 → 烧录复位 → 记录 `gaps` → **自动重读新 `.elf` 更新 `_SEGGER_RTT` 与 `watch_symbols` 地址** → 若为 `microlink_repl` 端口则自动重发 `vofa.send(...)` / `RTTView.start(...)` 恢复采样，杜绝改代码后地址偏移采出乱码。
- **`VOFA+ JustFloat` 脏帧防护**：由于 `JustFloat` 无帧头仅靠 `00 00 80 7f` 帧尾定界，解码器强制执行通道数帧长校验、丢弃 `NaN`/`Inf` 及复位窗口期残帧，并将丢弃计数写入 `SamplingQuality` 结构化告警，防止上电 Bootloader 乱码拉爆曲线 Y 轴与统计值。

### 2. Linux 串口可靠性
- 有唯一 SN 设备按 `/dev/serial/by-id/` 稳定绑定；无 SN 的 CH340/PL2303 自动降级为 `by-path` 并在 UI 标黄提示；新插线置顶闪烁 5 秒；默认过滤 `/dev/ttyS*` 幽灵端口；默认保持 DTR/RTS 拉低防误复位。
- **开箱自检（`emb doctor`）与无名双口互换**：内置 `emb doctor` 一键检查 `uucp`/`dialout` 组权限、CMSIS-DAP `udev` 规则、`libduckdb.so` 及已安装的外部逻辑分析仪 CLI（如 `sigrok-cli`、`u3logicanalyzer-cli`）可用性并输出精确修复命令；对无 USB 接口描述字的杂牌双口 DAPLink 提供一键 `swap-ports` 互换 UART/RTT 角色并持久化。

### 3. 本地默认安全、分级授权与 Headless 路径
- **IPC 监听策略**：本机**默认仅监听 Unix Domain Socket，默认关闭 LAN TCP**。工控机场景需显式启动 `daemon --listen 0.0.0.0:port --token <secret>` 开启 TCP；远程连接**默认只读**，需额外显式传入 `--allow-remote-act` 才放行写原语。
- **分级会话授权与 Headless 唯一路径**：只读观测原语永远零审批；写原语按风险分层授予会话级权限——低风险串口/RTT 发帧（`--grant-tx=<dev>`）与高风险烧录/复位/REPL 写（`--grant-flash=<dev>`）。
  - **纯 Headless（无 GPUI 在线）**：**严禁等待弹窗超时**，未授权直接秒返 `GRANT_REQUIRED`（`recovery_hint` 提示所需 `--grant-*` 参数）。
  - **GPUI 在线**：未预授权的写请求触发审批弹窗（15s 超时默认拒绝返回 `GRANT_EXPIRED`）；顶栏一键「人工接管锁」随时熔断返回 `LOCKED_BY_HUMAN`。

### 4. 防人机互抢状态机（单 Actor + `state_rev` + `人 > AI`）
- **单一写入者与版本广播**：连接状态机与 `workspace.toml` 写入权 100% 归 Daemon 单一 Actor 独占。GPUI 绝不在前端自行翻转开关，而是发指令给 Daemon，待 Daemon 推进全局单调版本号 `state_rev: u64` 并广播 `StateSnapshot` 后再重绘；AI 修改配置亦通过 `emb ctl` 走同一串行队列，杜绝配置覆写与状态脑裂。
- **`actual_state` 与 `admin_intent` 双字段隔离**：每个端口同时维护物理状态 `actual_state`（`Connected` / `SuspendedByFlash` / `Offline` / `Error`）与人工意图 `admin_intent`（`Auto` / `PausedByHuman` / `ReleasedToExternal`）。
  - 人类在 GPUI 手动断开端口时，`admin_intent` 置为 `PausedByHuman`；**AI 严禁私自重连**，调用 `bench_act` 时直接返回 `PAUSED_BY_HUMAN`（附 `recovery_hint`：“人类已手动断开，请勿重试，提示用户在 UI 恢复”）。
  - AI 执行烧录时，Daemon 将探针状态切为 `SuspendedByFlash` 并毫秒级推给 GPUI（界面置灰显示“AI 烧录中”），完成后自动恢复。

## 五、混合存储架构（`.spt/`）与生命周期矩阵

### 1. 目录结构与幂等崩溃恢复
| 路径 | 引擎 / 格式 | 职责与核心字段 |
| :--- | :--- | :--- |
| `meta.sqlite` | SQLite WAL | `sessions`、`devices`（含 `alias`、`note`、**`anchor_ns`**、`time_offset_ns`、`time_scale`）、`digital_signal_map`、`channels`、`segment_index`（含 `segment_seq`）、`minmax_pyramid`、`annotations`、`gaps`、**`action_log`**（`act_id, ts_ns, device_id, action, params_json, ref_annotation_id, before_summary, after_summary, state_rev`，统一承载 MCP 审计流与跨轮实验因果账本） |
| `hot_tail.bin` | 顺序追加二进制日志 | 每条记录带 `(segment_seq, crc32, payload)`；切分流程严格遵循：**写完 Parquet → 原子提交 `meta.sqlite` `segment_index` → 轮转截断 `hot_tail.bin`**。崩溃重启按 `segment_seq` 幂等重放，绝不重段或丢段 |
| `segments/*.parquet` | Parquet（Zstd/LZ4） | `samples_*.parquet`、`uniform_*.parquet`、`events_*.parquet`、`digital_*.parquet` |

### 2. `ring` 与 `full` 模式生命周期矩阵
| 组件 | `ring` 模式（日常默认） | `full` 模式（长烤/复现） |
| :--- | :--- | :--- |
| **RAM 内存环** | 常驻最近 `ram_ring_minutes` 分钟 | 常驻最近 `ram_ring_minutes` 分钟 |
| **`hot_tail.bin` → Parquet** | 正常顺序写与切分（`bench_sql` 与崩溃恢复行为完全一致） | 正常顺序写与切分 |
| **淘汰与停录** | 触达 `ring_max_minutes` 或 `ring_max_gb` 时，**整片删除最旧 Parquet 并原子更新 `segment_index`** | 永不删除旧分片；触达 `disk_free_floor_gb` 时自动停录并告警 |

### 3. 带锚点时间对齐公式与零物化视图
导入 `.vcd` / `.csv` 写入只读 `digital_*.parquet`，并在 `meta.sqlite` 的 `devices` 表记录 `anchor_ns`、`time_offset_ns`、`time_scale`（`f64`）。执行 `bench_sql` 前，先触发毫秒级 `flush_hot_tail()`，并由 `daemon` 将对齐表直接作为内存 CTE 注入 DuckDB（不依赖外部 `sqlite` 扩展）构建**零物化对齐视图**，供上层查询执行 `ASOF JOIN`：

```sql
-- daemon 运行时将 meta.sqlite 的 devices 对齐参数注入为内存表 mem_device_align
CREATE OR REPLACE VIEW v_digital_aligned AS
SELECT
    p.device_id,
    p.bank_id,
    d.anchor_ns + CAST(ROUND((p.ts_ns - d.anchor_ns) * d.time_scale) AS BIGINT) + d.time_offset_ns AS aligned_ts_ns,
    p.mask
FROM read_parquet('segments/digital_*.parquet') p
JOIN mem_device_align d ON p.device_id = d.device_id;
```

## 六、AI-First 五原语规范（`emb` CLI 主力 + MCP 双入口）

仅暴露 **5 个权限边界纯净的高杠杆原语**。终端型 Coding Agent 优先通过零延迟 **`emb` CLI** 调用（绕开 MCP Tool Search 延迟加载与审批摩擦），同时提供标准 MCP Server（附 `< 1.5 KB` 前置关键指令的 `server instructions`）：

| 原语（MCP / `emb` CLI） | 纯净权限边界 | 职责与交付分期 |
| :--- | :--- | :--- |
| **`bench_observe`** / `emb observe` | `ReadOnly`（零审批） | **主力原语（占 80% 调用），支持零参数调用**。聚焦优先级：**显式 `--focus` > 最新未处理 `annotation`（主区）+ 其余在线设备简短全局健康尾注 > 全部在线设备最近 10 秒广角快照**（`< 1.5 KB` `ObserveSummary`）。**Stage 1 交付时域/日志摘要，Stage 3 挂载 `spectral_hints`，Stage 5 挂载 `digital_edges`**。 |
| **`bench_act`** / `emb act` | `LiveWrite`（分级会话授权） | **唯一硬件变更原语**：统一承载串口/RTT 发送、MicroLink REPL 指令、`probe-rs` 烧录/复位及 `release_probe` / `reattach`，支持可选 `ref_annotation_id` 关联对比区间；Stage 5 起支持 `--with-logic` 调用 `LogicCaptureBackend` 同步抓物理总线并跑 SPI/I2C/UART 解码。执行后返回**操作前后对比摘要**，Stage 2 起同步记入 `action_log`。 |
| **`bench_spectrum`** / `emb spectrum` | `ReadOnly`（零审批） | Stage 3 交付：频域深度诊断（PSD Top-N、基频与谐波、THD/SNR/SINAD/ENOB、滤波对比），强制附带结构化实测 `SamplingQuality`。 |
| **`bench_sql`** / `emb sql` | `ReadOnly`（零审批） | Stage 2 交付：自动 `flush_hot_tail()` 后在只读 DuckDB 执行 SQL（含 `action_log` 历史回溯；默认 `LIMIT 200` 与字节截断）。 |
| **`bench_control`** / `emb ctl` | `LocalMeta`（不碰硬件写） | 本地硬件发现与会话元数据管理：`scan`（枚举未纳管 USB/DAPLink 供 AI 结合代码生成配置）、`apply_config`（走 Daemon 单队列更新 `workspace.toml`）、`import_vcd`、`update_note`、`add_annotation`。与 MCU 硬件写入完全隔离。 |

### 消除冷启动失明与多仓库防串台（Stage 1 正式交付物）
- **精简 `AGENTS.md` 模板** + **`< 1.5 KB` MCP `server instructions`**（前置“先调 `emb observe` / `bench_observe` 再改代码”硬规则）；`embeddedbench://live-context` MCP Resource 定位为辅助引用入口。
- **多仓库工作区显式路由**：`emb` CLI 从当前工作目录向上查找最近的 `workspace.toml` 并随请求上报给 `embd`，Daemon 平滑切换活跃工作区（不中断未变动设备的采集）；**若向上查找失败，直接返回 `WORKSPACE_NOT_FOUND`（附提示传 `--workspace` 或先 `emb ctl scan`），严禁静默回退到上次活跃项目**，杜绝跨仓库误发指令或误烧录。

## 七、GPUI 薄壳信息架构与节流数据面

### 1. 五视角主导航（服务人类结构，绝不反绑 AI）
1. **设备与端口（Devices）**：两栏主从结构（左栏统一设备树含已配置设备子端口开关 + 新发现热插拔高亮；右栏认领、手动备注、`.elf` 符号绑定与端口配置）。
2. **数据曲线（Curves / MSO）**：多通道实时波形 + `.vcd` 逻辑轨、分轨/叠加、时基触发、鼠标框选异常打标给 AI。
3. **高阶频谱（Spectrum）**：PSD 功率谱、STFT 实时瀑布图、滤波预览、PeakHold、双游标与 Top-N 谐波表。
4. **聚合终端（Console & TX）**：多设备单调时间轴日志、心跳折叠、HEX/ASCII 与快捷指令发送。
5. **会话与联查（Sessions & SQL）**：`.spt` 会话切换、AI 标记与 `action_log` 跳转、DuckDB 联查与 MCP 审计流。

### 2. 数据面节流与 Stage 4 首版克制清单
- **按需节流推送**：二进制波形数据面仅在**有新采样到达或视口变化时**推送降采样帧（上限 **60 FPS**，禁止无变化空推 120 FPS 撑爆带宽）。
- **Stage 4 首版明确不做**：暂不做双通道相干性 $\gamma^2(f)$ 独立图、复杂多游标脚本与自定义主题编辑器；优先打磨设备树、流畅多轨曲线、基础 PSD/瀑布图、框选打标与授权门控。

## 八、AI 优先的倒置实施路线与可判定验收门禁

| 阶段 | 涉及 Crate | 核心交付 | 可判定硬验收门禁（Gate） |
| :--- | :--- | :--- | :--- |
| **Stage 0：契约冻结与测试桩** | `core-model`、`storage`（DDL）、`transport`（`pty` 桩） | 冻结全部 Rust Struct/Trait、`ObserveSummary` 与截断优先级、`StateSnapshot`/`state_rev`、结构化 `ErrorCode` 响应、带 `anchor_ns` 对齐公式、`workspace.toml`、`meta.sqlite` DDL（含 `digital_signal_map` 与 `action_log`）、Parquet Schema、5 原语 JSON Schema（预留 `spectral_hints`/`digital_edges`）；交付 `pty` 伪串口 + 录制 Parquet 回放 fixture 与 CI | `cargo test` 全绿；序列化往返、对齐公式精度（`1e13 ns` 跨度舍入误差 `< 1 ns`）、`ObserveSummary` 1.5KB 配额截断、符号字节宽度校验与 `pty` 回放单测全部通过 |
| **Stage 1：AI 闭环（零 GUI）** | `transport`、`pipeline`、`daemon`（MCP + `emb` CLI + RAM 环） | 多串口并发 + 双口 DAPLink/MicroLink 聚合与 REPL 预设 + `probe-rs` RTT/烧录（含长事务读写互斥与 `.elf` 热重载）+ VOFA+ JustFloat（含脏帧防护与实测 `effective_hz`/`jitter_p95_us`）+ Headless 分级授权（`--grant-tx`/`--grant-flash`）+ `emb doctor` + **`bench_observe`（时域/日志版）/`bench_act`/`bench_control`** + `AGENTS.md` 与 `<1.5KB` `server instructions` | ① `pty` 并发压测、长事务互斥与 Headless `GRANT_REQUIRED`/`WORKSPACE_NOT_FOUND` 回归全绿；② 真实板子 5 个固定排查用例实测：Agent 业务首调用（不含 `--help`/`doctor`）命中 `observe` ≥ 80%，`act` 后拿到前后对比摘要覆盖率 100%；无 USB 死锁 |
| **Stage 2：混合存储 A + DuckDB** | `storage`、`daemon` | `meta.sqlite` WAL（含 `action_log` 自动记账）+ `hot_tail.bin`（`segment_seq + crc32`）+ Parquet 切分与 `ring` 整片淘汰 + MinMax 金字塔 + 内存 CTE 注入 DuckDB `bench_sql`（零 `sqlite` 扩展依赖） | 200k samples/s 压测无崩溃；强杀进程幂等恢复零丢包零重段；`ring` 超水位整片淘汰正常；DuckDB `SamplePoint × RawEvent` `ASOF JOIN` < 200 ms 且 `action_log` 可按 `act_id` 完整回溯 |
| **Stage 3：高阶频谱 DSP** | `dsp`、`daemon` | PSD、STFT、基频/谐波、THD/SNR/SINAD/ENOB、数字滤波、结构化 `SamplingQuality` 判定 + `bench_spectrum` + 将 `spectral_hints` 挂载进 `bench_observe` | 合成已知频点/谐波信号数学精度回归全绿；抖动 `JustFloat` 必触发结构化 `SamplingQuality` 告警而非静默出假主峰 |
| **Stage 4：克制的 GPUI 驾驶舱** | `gpui-app`、`daemon`（节流二进制 IPC） | 五视角导航 + 两栏设备树 + 60 FPS 节流多轨曲线/基础 PSD 与瀑布图 + 聚合终端 + 框选打标 + 会话授权弹窗与人工接管锁 | 关闭 GPUI 后台录制与 AI 会话不中断；框选打标后 `emb observe` 聚焦该区间且保留其余设备尾注；人工接管锁 100% 返回 `LOCKED_BY_HUMAN` |
| **Stage 5：可插拔逻辑分析仪联动与对齐** | `storage`（VCD/CSV 导入）、`daemon`（`LogicCaptureBackend`）、`gpui-app` | 可插拔 `LogicCaptureBackend` 外部 CLI 适配（首版实现 `SigrokCliBackend`，预留 `u3logicanalyzer-cli` 等，零 C FFI）+ `emb act --with-logic` 联动抓包与 SPI/I2C/UART 解码入库 + 离线 `.vcd`/`.csv` 导入、`digital_signal_map`、`digital_edges` 挂载进 `bench_observe`、GPUI 锚定拖拽与 DuckDB `v_digital_aligned` 零物化视图 | ① 联动 `SigrokCliBackend` 在烧录/发指令窗口同步抓包并自动入库解码；② 离线导入 `.vcd`/`.csv` 完成微秒级对齐（对齐残差 `< 1 µs`），并用 `bench_sql` `ASOF JOIN` 准确还原事件瞬间引脚电平与总线字节 |
