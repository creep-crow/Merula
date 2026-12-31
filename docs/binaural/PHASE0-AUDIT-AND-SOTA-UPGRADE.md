# Merula 双耳空间音频引擎 Phase 0 深度审计与 SOTA 旗舰级演进方案

> **报告日期**：`2026-12-27`
> **审计快照**：`creep-crow/Merula`（`HEAD = 2576ba1` + `d:\merula` 已暂存 Phase 0 工作区，Apache-2.0）
> **同目录关联文档**：一手技术调研 [`RESEARCH-REPORT.md`](./RESEARCH-REPORT.md) · 架构规格 [`ARCHITECTURE.md`](./ARCHITECTURE.md) · Phase 0 交接基线 [`FOUNDATION-HANDOFF.md`](./FOUNDATION-HANDOFF.md) · Stitch 协同指南 [`STITCH-LOOP-GUIDE.md`](./STITCH-LOOP-GUIDE.md)
> **专属 Stitch 工作区**：`4d0ccbd6-7588-4d62-97b1-4ef01c1df141`（`merula`，单仓库 `creep-crow/Merula`）· 优先分组 `9975666b-e744-4b7b-8526-f13bd836d3de`（`Binaural Spatial Engine`）· 领域 Loop：`zpm0_WtiI6Y`（Loop 1 空间与定位）、`HqZTNO6vfrA`（Loop 2 外化与头追）、`RKawVBD_8hk`（Loop 3 个性化与 HpTF/UX）、`IVUmqCctgM0`（Loop 4 跨层门禁）· 主技能 `merula-binaural-architecture`

---

### 透明兜底与多通道核验回执（Mandatory `web-research` Receipt）

- **`local-basalt` 网关状态披露**：本会话执行环境中未安装/未挂载 `local-basalt`（`cursor-bridge`）MCP 服务，因此无法调用本地无审查网页网关。
- **补偿与一手核验流水线**：
  1. **2 路只读本地代码深度审计**：全量逐行核验 `modules/binaural-renderer/` 全部 11 个源文件及 `tests/phase0_contracts.rs`（含仓库自托管 Rust 工具链实查），以及 `modules/croksor/`、`modules/zig-scheduler/`、`modules/telemetry/`、`modules/visualization-frontend/`、`tools/ci/` 端到端胶水层与 6 组只读实机测试执行。
  2. **4 路并行源码级 `web-research`（`Gemini Helium (High)`）**：针对直达 HRIR/SOFA 2.1、HOA MagLS/BiMagLS/CovConst、动态房间 SDN/FDN/DVN/NUPOLS/Crossfeed、以及 AutoEq/HpTF/Binaspect/400 Hz 头追/Win11 双重空间化 API，直接抓取各开源仓库原始源码、crates.io API、docs.rs、Microsoft Learn / `MicrosoftDocs/winrt-api` 与 Crossref / arXiv API。
  3. **1 路独立一手事实仲裁（`Gemini Hydrogen (High)`）**：对 18+ 项关键一手 URL（HTTP 200）执行源码与许可证终裁，逐项定案 `sofar 0.4.2` 纯 Rust 边界、纯 Rust HDF5/NetCDF-4 crate 生态、Win11 非提权检测 API、SAF `ISC` 单文件头与一阶 Spagnol DVF 拓扑、`AOMediaCodec/roar` `BSD-3-Clause-Clear + AOM Patent License 1.0` 合规条件、以及 `OpenTrack`/`CCTrack`/`Supperware` 线协议字节布局。
- **反幻觉红线**：所有付费墙、HTTP 403/404、未编译实测或需硬件实机验证的条目，均在 §6 完整透明登记，严禁以摘要冒充正文或伪造已测结论。

---

## 1. 执行摘要与总判定（Phase 0 真实状态 vs 旗舰目标）

### 1.1 总判定：`BLOCKED`（脚手架已贯通，但存在 CI 红灯、崩溃隐患与占位级 DSP）

对 `HEAD 2576ba1` 及其已暂存 Phase 0 工作区的全栈审计表明：**Merula 已成功打通 `SceneIngest → Backend::Binaural → 2ch output_processing (EQ + 65k-tap UPOLS + Limiter) → WASAPI/ASIO` 的无锁数据主干，但当前 Phase 0 远未达到可合入与可交付门控，整体处于 `BLOCKED` 状态。**

具体呈现为“三层分化”：

1. **已扎实落地、可直接复用的骨架资产**：
   - `modules/binaural-renderer`（`nsp-binaural` v0.1.0，Rust Edition 2024，`#![forbid(unsafe_code)]`）热路径 `process_block` 与 `update` 实现零堆分配、零互斥锁；
   - `pose.rs` 实现了安全的无锁读三重试 seqlock（`Snapshot<9>` / `AtomicHeadPoseSlot`）；
   - `hoa_bus.rs::encode()` 精确实现了 0–4 阶实球谐 ACN/SN3D 编码；
   - `metrics.rs` 精确实现了 48 kHz ITU-R BS.1770-4 K 加权双二阶滤波与 400 ms / 75% 重叠双门限集成响度；
   - `hptf.rs` 具备正确的 `>= 8×` FFT 实倒谱 Hilbert 最小相位转换；
   - Croksor 侧 `SceneIngest` 完整保留了未量化原始 Windows `[f64; 3]` 坐标（含 $d < 1\text{ m}$ 与负仰角），`NSPO`/`NSPT`/断流淡化/`upmixed_bed` 全链路完好，且 2 声道 `outputProcessing`（参量 EQ + 65,536-tap UPOLS 卷积）已在 WASAPI 与 ASIO 双后端成功解锁。

2. **必须立即止血的 CI 红灯、崩溃与数值毒化缺陷（P0 阻断）**：
   - **Windows CI 已红灯**：`modules/croksor/test_abi_exports.py` 实跑 **2/10 FAIL**（`46 != 42`、`56 != 52`），新增 4 个双耳 C ABI 导出后未同步更新测试计数与 `modules/croksor/README.md:44`（Linux `lint.yml` 仅跑 `tools/ci` 单测而漏检）。
   - **`8.1.4.4` 静态床位触发渲染线程致命崩溃**：`native-receiver`（`lib.rs:155-156`）转发全部 19 个 Windows `AudioObjectType` 静态位（含 `8192..=131072` 底部与 `BackCenter`），`media-foundation`（`spatial_submit.h:250`）亦发射 `BackCenter`，而 `scene_ingest.rs:235-237` 硬编码仅接受 12 声道 `7.1.4`，收到扩展床位即返回 `Err("Unsupported static type")` 导致 Croksor 渲染工作线程直接中止。
   - **有限输入 `NaN` 永久毒化状态**：`lib.rs:416` 仅校验 `is_finite()` 未限制坐标幅值，传入 `[1e308, 0.0, 0.0]` 会在 `pose.rs:132` 产生 `0 * Inf = NaN`，永久污染所有 `voices`/`meters`/`powers`/`gains`。
   - **跨层安全与一致性缺口**：3 个新增 C ABI 函数漏写 `catch_unwind`（`binaural.rs:378,387,414`）；`host.zig:255-280` 热重载非原子且存在未判空的 `pipeline.?`；`binaural.rs:139` 硬卡 `MAX_CONVOLUTION_L1_NORM = 32.0` 拒收真实控制室 BRIR；SOFA/BRIR 缺少符号链接与文件体积上限校验；Windows 11 双重空间化探测完全空白。

3. **核心 DSP 仍停留在占位桩，且存在 160 对象 CPU 悬崖与“假绿”契约测试**：
   - 全部核心声学模块均存在硬伤：`hrtf.rs` 仅 2-tap 合成核且存在中矢面左右耳反对称 Bug（正前方凭空偏左 `+0.34..+0.53 dB`）；`hoa_bus.rs::project()` 根本不是 HOA 总线（把 25 维 SH 压成 1 个标量且完全丢弃 4 阶，逐对象跑 2-tap 延迟线“作弊”通过低频 ITD 测试）；`room.rs` 仅单声道 6-tap 早反射 + 256-tap 无阻尼白脉冲尾音（320 echoes/s 金属颗粒感）；`crossfeed.rs` 在合法参数下反转低频左右声道极性且产生高达 `+5.26 dB` 侧声道梳状峰值；`MeasuredRoom` BRIR 始终返回 `BrirLoadFailed`；`equal_loudness_match` 用实时 400/50 ms AGC 导致混响尾音被压低 `-6 dB`；`hptf.rs` 完全未接入引擎且在 10 kHz 处存在 2-oct 突变。
   - **160 对象算力悬崖**：`direct_path.rs:65-68` 把 4 点立方 Lagrange 写在 32-tap 循环内部（`K_direct=64` 达 **1.966 亿次/秒** 标量插值）；2,786 槽位线性扫描每 10 ms 高达 `92.1 万` 次探测；音频热栈帧合计约 **`200 KB`**；且三种模式引擎每块无条件全部执行。
   - **测试盲区**：`tests/phase0_contracts.rs` 中 `T1–T9` 存在大量同义反复/白盒镜像/宽松阈值（`T5` 允许 60% 峰值爆音、`T7` 校验自己刚初始化的零数组），`sofa.rs` 全模块覆盖率为 **0%**。

### 1.2 Phase 0 全栈真实状态记分卡

| 架构层次 | 代表文件 / 套件 | 当前真实评级 | 核心现状与距旗舰目标差距 |
|---|---|---|---|
| **Crate 底座与工具链** | `modules/binaural-renderer/Cargo.toml`, `pose.rs`, `metrics.rs` | **PARTIAL（骨架可用）** | `#![forbid(unsafe_code)]`、零分配热路径、BS.1770-4 响度与无锁 seqlock 扎实；缺 `realfft`/`rubato`/SIMD，`pose.rs` 有 6DoF 坐标系错配。 |
| **Path A 直达与 SOFA** | `hrtf.rs`, `direct_path.rs`, `sofa.rs` | **STUB / DEFECTIVE** | 2-tap 合成核中矢面偏左、Lagrange 放 tap 内循环造成 196.6M/s 算力悬崖、`sofa.rs` 拒收真实 SADIE II/HUTUBS/MIMO SRIR 且 0% 测试覆盖。 |
| **Path B HOA 总线** | `hoa_bus.rs`, `lib.rs` | **FAKE STUB** | 仅 `encode()` 正确；无 HOA 音频总线、无 SH 旋转、无 MagLS/BiMagLS/CovConst，4 阶零生效。 |
| **Path C 外化 / BRIR / Crossfeed** | `room.rs`, `crossfeed.rs`, `lib.rs` | **STUB / DEFECTIVE** | 单声道 256-tap 无阻尼 FIR、BRIR 未实现、Crossfeed 极性反转与 `+5.26 dB` 梳状峰、AGC 压尾 `-6 dB`、线性淡化 `-3 dB` 凹陷。 |
| **HpTF 最小相位** | `hptf.rs` | **ORPHAN** | Hilbert 倒谱正确但未接入 `BinauralEngine`，10 kHz 2-oct 阶跃跳变，全局缩幅偏移 0 dB 通带，缺 `mu + k*sigma`。 |
| **Croksor FFI 与场景入口** | `scene_ingest.rs`, `binaural.rs`, `packet.rs` | **FAIL-BLOCKER** | 原始 `[f64; 3]` 完好，但 `test_abi_exports.py` 红灯、`8.1.4.4` 致命崩溃、3 导出缺 `catch_unwind`、`88+90 KB` 栈压、BRIR L1 限幅拒收。 |
| **Zig 调度 / Schema / WebHost** | `host.zig`, `web_host.zig`, `desktop_playback.zig`, `playback.schema.json` | **PARTIAL / DEFECTIVE** | 2ch EQ/UPOLS 已解锁；但热重载非原子、错误映射归因错乱、锁定 48 kHz/`7.1.4`、头追未接入、Win11 双重空间化探测为 0。 |
| **Telemetry & 前端 Observatory** | `service.py`, `app.js`, `configuration.js`, `listener-follow.js` | **PARTIAL** | 三模式配置与 2ch 卷积 UI 已出；但 ASIO+Binaural 误显 WASAPI 行、`binauralMetrics` 诊断字段全丢弃、无 Binaspect/头追 3D 视图。 |
| **契约测试与 CI 门控** | `phase0_contracts.rs`, `test_abi_exports.py`, `Test-Candidate.ps1` | **FAIL-BLOCKER** | CI 脚本已接线，但 Windows CI 红灯、`T1–T9` 假绿严重、Croksor/Zig/WebHost/Telemetry/前端均无双耳集成测试。 |

---

## 2. Phase 0 架构与代码逐层深度审计

### 2.1 `modules/binaural-renderer` 11 模块成熟度全景表

**工具链与依赖核验（只读实查）**：仓库固定工具链完整位于 `d:\merula\work\rust\cargo\bin\cargo.exe`（`CARGO_HOME=d:\merula\work\rust\cargo`，`RUSTUP_HOME=d:\merula\work\rust\rustup`，版本 `cargo 1.97.1 (c980f4866 2026-06-30)`，目标 `+1.97.1-x86_64-pc-windows-gnullvm`），并保留已有构建缓存 `d:\merula\build\ci-test\binaural-renderer`。`modules/binaural-renderer/Cargo.toml` 与 `Cargo.lock` 仅引入 **2 个直接依赖**（总计 19 个 crate）：`rustfft = "=6.4.1"`（复数 C2C FFT）与 `sofar = { version = "=0.4.2", default-features = false }`（纯 Rust HDF5 解析，`dsp`/`resample` 均已关闭），**当前无 `realfft`、无 `rubato`、无任何 SIMD crate**。

| 文件路径 | 行数 | 成熟度定性 | 关键符号 | 实际实现深度 vs 架构规格（[`ARCHITECTURE.md`](./ARCHITECTURE.md)） |
|---|---:|---|---|---|
| `src/scene.rs` | 112 | **数据模型较扎实** | `BedChannel` (17 变体), `ObjectSlice`, `BedSlice`, `SceneFrame`, `BED_714`, `spherical`, `cartesian` | Windows R/U/B 坐标系与球坐标映射准确；床方向固定 `r = 1.0 m`（`L71-95`）；无 ADM 辅助与距离解耦标记。 |
| `src/pose.rs` | 141 | **部分可用 / 6DoF 错配** | `Snapshot<9>`, `AtomicHeadPoseSlot`, `HeadPose::relative` | 安全 Rust 无锁三重试 seqlock（`L25-116`）；**缺失**：`flags` bit 2 归零（`L10`）、`head_pose_age_us`（`lib.rs:64`）、姿态 SLERP/平滑；**硬伤**：`pos_xyz_m` 与 `quat_xyzw` 坐标系错配（`L124-139`）。 |
| `src/sofa.rs` | 191 | **窄子集 + 缺陷 DSP** | `Profile::load`, `magls_decoder_matrix` | 调用 `sofar::reader::Hrtf::open` 解析 HDF5（`L21`），2048 点 Fibonacci CTF（`L77-89`）+ DTF/最小相位（`L105-128`）；**缺失**：重采样、球坐标 `ListenerView`、`SingleRoomMIMOSRIR`、`M×1`/`I×1` `Data.Delay`、MagLS 矩阵（`L167-169` 恒返回 `None`）；**0% 测试覆盖**。 |
| `src/hrtf.rs` | 25 | **玩具级 2-tap 桩** | `TAPS = 32`, `Kernel::synthetic` | `TAPS = 32`（`0.67 ms`），合成核仅 **2 个非零 FIR tap**（`L18-22`），Kuhn 低频 ITD，无耳廓凹陷，无 `NearFieldDvf`（`lib.rs:95-104` 未实现、`hybrid.near_field_dvf` 从未读取）；**严重中矢面 ILD 偏左 Bug**（`L10-22`）。 |
| `src/direct_path.rs` | 90 | **标量 FIR / 算力悬崖** | `fractional`, `Voice` (128-sample ring) | 4 点立方 Lagrange（`L27-37`），但在 `j=0..length` **tap 内循环重复调用 `fractional()`**（`L65-68`）；`itd=0` 处存在 $C^0$ 斜率折点（`L64`）；非全通高频滚降；新声部无淡入（`L47-49`）。 |
| `src/hoa_bus.rs` | 37 | **欺骗性假桩（非 HOA）** | `encode`, `n3d_scale`, `project` | `encode()`（`L7-32`）精确计算 0–4 阶 ACN/SN3D（`n3d_scale` 生产死代码）；**无 HOA 音频总线、无 SH 旋转、无 MagLS/BiMagLS**；`project()`（`L33-36`）退化为 1 个标量且完全忽略 4 阶，逐对象跑 2-tap `Voice`。 |
| `src/room.rs` | 66 | **原始单声道抽头 FIR** | `Room`, `Room::configure_precomputed`（Phase 0 快照为同步配置入口，现由 `prepare_room` 预计算替代）, `Room::add` | 仅单声道 `send` 输入，静态 6-tap 早反射（`L25-29`）+ 256-tap 无滤波白脉冲尾音（`L32-39`）；**非 SDN/ISM、非 FDN/DVN、无声源/头姿相关、无高频阻尼**；`RoomReverbEngine` 未实现；BRIR 未实现且 `MeasuredRoom` 只收 2ch 立体声。 |
| `src/crossfeed.rs` | 29 | **有极性/梳状 Bug 的 M/S 桩** | `Crossfeed`, `Crossfeed::process` | 差声道 1 极点 LP + 分数延迟（`L8-28`）；单声道 `L+R` 严格单位增益，但同侧延迟相减导致侧声道高达 `+5.26 dB` 梳状峰，合法配置下 `feed > 1` 导致低频左右声道极性反转。 |
| `src/hptf.rs` | 69 | **孤立倒谱工具** | `minimum_phase`, `inverse_filter` | 实倒谱 Hilbert 最小相位（`L3-31`，`>=8×` FFT `L41`）数学有效，`+6 dB` 上限通过全局衰减实现（`L56,64`）；**缺失**：`mu + k*sigma`、`1/2`-oct 平滑（10 kHz 突切 2-oct 盒窗 `L49-53`），且**从未接入 `BinauralEngine`**。 |
| `src/metrics.rs` | 65 | **扎实的 LUFS / 基础 IC** | `Filter`, `integrated_lufs`, `correlation` | 精确 48 kHz BS.1770-4 K 加权双二阶（`L16-23`）与 400 ms / 75% 双门限集成响度（`L28-51`）；`correlation()`（`L52-64`）仅宽带零滞后相关，非分频带 `IC(f)` 或最大滞后 IACC。 |
| `src/lib.rs` | 546 | **零分配编排器（多处捷径）** | `BinauralEngine`, `BinauralConfig`, `BinauralMetrics`, `route`, `process_block` | 每块无条件跑满 3 引擎 + 171+ 声部；400/50 ms 动态 AGC（`L508-521`）；256-sample 线性模式淡化（`L496-501`）；丢弃 `near_field_dvf`/`decay_trim_s`；`measured_itd_us_front` 与 `head_pose_age_us` 恒为 `0`（`L480-488`）。 |

### 2.2 声学与心理声学硬伤清单（逐项公式与数值证据）

1. **【严重】中矢面双耳对称性破缺（`hrtf.rs:10-22`, `hoa_bus.rs:34-36`）**：
   - `Kernel::synthetic` 计算 `shade = 0.25 * side + 0.04 * el.sin() + 0.025 * az.cos() * el.cos()`，`hoa_bus::project` 计算 `0.25 * y[1] + 0.025 * y[3] + 0.04 * y[2] - 0.02 * y[9]`，两者均把**左右对称的前后分量与仰角分量**直接塞进了**左右反对称**的耳间权重 `[+shade, -shade]`。
   - **定量后果**：正前方中心（`az = 0°, el = 0°`）凭空产生 **`+0.34 dB`（DC）至 `+0.53 dB`（Nyquist）左耳偏置 ILD**；正顶声道 `TopCenter`（`el = +90°`）产生 **`+0.55..+0.85 dB` 左耳偏置 ILD**；正后方 `BackCenter` 则向右耳偏斜。
2. **【严重】非物理宽带 ILD 与全频统一低频 ITD（`hrtf.rs:15-22`）**：
   - 2-tap 合成核在 `±90°` 处给出 **`+2.82 dB` 的 DC/31.5 Hz 极低频 ILD**（真实人头衍射在极低频趋近 `0 dB`），而在 24 kHz 仅给 **`+5.45 dB`**（真实人头侧向遮蔽达 `12–20 dB`），完全缺失耳廓凹陷（pinna notches）。
   - 将 Kuhn 低频渐近式 $\mathrm{ITD}_{\text{LF}} = \frac{3 a}{c}\sin(\text{az})$（`90°` 时 `765 µs`）统一施加于高频，高估高频 ITD 约 **`17–50%`**；`NearFieldDvf`（`lib.rs:95-104`）完全未实现，配置项 `hybrid.near_field_dvf` 成为死字段。
3. **【高】Lagrange 高频滚降、`itd = 0` 折点、3-NN 跳变与 Top-K 抖动（`direct_path.rs:27-37,47-49,64`, `sofa.rs:132-151`, `lib.rs:422-458`）**：
   - 4 点立方 Lagrange 非全通，在分数相位 `t = 0.5` 时于 10 kHz 产生 **`~1.2 dB` 衰减**，于 18–20 kHz 滚降 **`> 6 dB`**。
   - `delay = 1.0 + (∓itd).max(0.0)`（`direct_path.rs:64`）在 `itd = 0` 处存在 $C^0$ 一阶导数折点，声源跨越中矢面时出现非对称多普勒频移（对称基延迟 `base ± 0.5 * itd` 即可根除）；新声部启用无淡入（`L47-49`）。
   - `sofa.rs:132-151` 采用 3-NN `1 / (1 - dot)` 反距离加权（而非球面 Delaunay 重心插值），第 3 邻居切换时 HRIR 瞬时跳变，非均匀网格出现非凸外推；盲目按 `radius / 0.0875` 缩放而忽略 SOFA 受试者实际头径；直接无窗截断到 `TAPS = 32`（`0.67 ms`，频率分辨率仅 `1500 Hz`，摧毁耳廓、躯干与低频谱细节）。
   - Top-K 选路（`lib.rs:422-458`）的 `2×`（`3 dB`）滞回基于单块瞬时能量且无时间保持窗，瞬态间隙（`energy == 0`）即刻在直达（32-tap SOFA）与溢出（2-tap 合成）之间反复横跳，引发可闻音色与 ITD 阶跃。
4. **【严重】欺骗性 Path B `hoa_bus::project` 与 LFE 串扰漏洞（`hoa_bus.rs:7-36`, `lib.rs:401-410,448-470,504-505`）**：
   - `hoa_bus::project` 仅读取 `y[1], y[2], y[3], y[9]`（**4 阶与 3 阶输出比特级一致**），不存在 $(N+1)^2$ HOA 声场总线、无 SH 旋转、无 MagLS/BiMagLS 与协方差约束。
   - Path B 在 `31.5–1500 Hz` 能保留低频相位仅因逐对象偷跑独立分数延迟线（作弊），而非 Ambisonics 解码器真实能力。
   - LFE 在 Spatial/BRIR 中严格旁路，但 `ReferenceCrossfeed` 误将 LFE 乘以 `hybrid.lfe_gain_db`（`lib.rs:505`），且 LFE 增益变更无斜坡平滑。
5. **【高】6DoF 坐标系错配、床声道坍塌与头追失明房间（`scene.rs:71-112`, `pose.rs:10,119-139`, `lib.rs:338-342,467,479-482`）**：
   - Windows R/U/B `[+X right, +Y up, +Z back]` 与球坐标及 SOFA `[+X front, +Y left, +Z up]` 映射以及 R/F/U 下的四元数逆旋转（`r - w*t + v_q × t`）在 Yaw/Pitch/Roll 符号上正确；
   - **缺陷 A（6DoF 错配）**：`pose.rs:124-128` 直接在 Windows R/U/B 中减去 `pos_xyz_m`，而 `quat_xyzw`（`L119,130`）显式定义于 R/F/U `[X, -Z, Y]`，同一追踪器上报的 6DoF 位姿会出现 **Y/Z 轴互换与深度平移取反**。
   - **缺陷 B（6DoF 床声道翻转）**：`lib.rs:467` 将固定 `r = 1.0 m` 的床方向向量送入 `pose.relative(...)`，听者向前平移 `>= 1.0 m` 时 `FrontCenter` 直接翻转到脑后。
   - **缺陷 C（房间/BRIR 忽略头姿与 send 泵动）**：`self.stereo`、`MeasuredRoom` 与 `Room` 均不随 `HeadPose` 旋转；但 `drr_front_protect_db`（`lib.rs:341-342`）按旋转后的 `az/el` 衰减房间发送量，导致转头时全局混响音量上下泵动。
6. **【严重】原始单声道抽头 FIR `room.rs` 与空壳 BRIR（`room.rs:23-64`, `lib.rs:107-116,230-236,479-482`）**：
   - 所有声源汇入单一单声道 `send`；6 个固定早反射抽头恒定偏向固定时差（右耳 `+13..15`、左耳 `+23..25` 样点），与声源方位及头姿完全无关。
   - 256-tap 无滤波白脉冲晚混响在 `rt60 = 0.8 s` 时密度仅 **`320 echoes/sec`**（远低于消除颗粒感所需的 `>= 1500–4000/s`），密度恒定而非物理 $t^2$ 增长，且零高频空气/墙面吸收（强烈金属高频嘶声）。
   - `±24` 样点（`±0.5 ms`）均匀随机双耳延迟仅给出近似自由场 `sinc(kd)`（等效耳距 `d_eff = 0.175 m`，首零点 `~980 Hz`，而非刚球绕射 `~550–700 Hz`），在稀疏抽头加指数衰减下方差极大，且忽略 `head_radius_m`。
   - `MeasuredRoom` 在 `BinauralEngine::new` 中始终报错 `BrirLoadFailed`，且 trait 签名仅接收预先混缩为 2 声道的 `self.stereo`，彻底丢失环绕/天空声道拓扑与头追能力。
7. **【高】Crossfeed 低频极性反转与 `+5.26 dB` 梳状峰值（`crossfeed.rs:8-28`）**：
   - 虽然 `L + R` 单声道和严格单位增益，但在合法参数 `angle_deg = 15°, feed_db = 0 dB` 下，`feed = 1.115 > 1`、`amount = 0.527 > 0.5`，**低频立体声差声道极性直接反转**（纯左声道输入变成 `R' = 0.527 > L' = 0.473`）。
   - 从同侧声道减去延迟后的 `L - R` 引发剧烈侧声道梳状峰值：默认配置在 `~1450 Hz` 处突起 **`+2.44 dB`**，在合法配置 `0 dB / 1500 Hz / 400 µs` 下于 `~1 kHz` 处突起高达 **`+5.26 dB`**。
8. **【高】实时 AGC 混响压尾、线性 `-3 dB` 模式淡化与参数跳变点击（`lib.rs:490-544`）**：
   - `FADE = 256`（`5.33 ms`）为线性幅值升余弦，非相干模式切换中点出现 **`-3 dB`** 能量凹陷；
   - `equal_loudness_match` 实为 400 ms / 50 ms 实时 AGC（`(powers[0] / powers[j]).sqrt().clamp(0.5, 2.0)`）：干声停顿后将混响尾音最高压低 **`-6 dB`**，当 `powers[0]` 越过 `1e-9` 阈值时瞬间跳涨 `+6 dB`，且把 Spatial/BRIR 电平错误耦合到 `CrossfeedConfig`；
   - `update()` 修改 `externalization`、`room_dims_m`、`rt60_mid_s`、`lfe_gain_db`、`crossfeed` 均无系数平滑，直接阶跃爆音。
9. **【高】`sofa.rs` 真实 AES69-2022 文件大面积拒收（`sofa.rs:21-169`）**：
   - 硬拒 `Data.SamplingRate != [48000.0]`（`L28`，无重采样）；
   - 不检查 `ListenerView:Type` 即硬拒 `ListenerView != [1,0,0]` / `ListenerUp != [0,0,1]` / `ListenerPosition != [0,0,0]`（`L39-41`），直接拒收合法的球坐标 `[0,0,1]` 朝向及非零人头高度的标准 SADIE II / HUTUBS / KEMAR 文件；
   - 硬拒 `SingleRoomMIMOSRIR`（`L25` + `sofar` 3D 限制）与合法 `I×1`（`len == 1`）/ `M×1`（`len == m`）形状的 `Data.Delay`（`L32`）；
   - 忽略 `ReceiverPosition`（左右耳顺序）与 `SourcePosition:Units`（弧度 vs 角度）；
   - 15% 阈值整数样点 onset ITD（`L113-114`）带来 `±20.8 µs` 量化台阶并对前振铃敏感；`Profile::load` 循环内部重复新建 `FftPlanner::new()` 共 `2 * M` 次。
10. **【中】孤立 `hptf.rs` 的 10 kHz 断崖与通带偏移（`hptf.rs:3-69`）**：
    - `<= 10 kHz` 零平滑，`> 10 kHz` 在 `L49-53` 突然切换为 `[idx/2, 2*idx]` **2 倍频程线性频点盒窗**，在 10 kHz 产生频响阶跃；
    - 无窗截断引发的过冲靠 `L64` 全局拉低整条 FIR 增益来压制，导致 0 dB 通带电平漂移；且完全未接入 `BinauralEngine`。

### 2.3 实时安全、数值稳定与 160 对象 CPU 悬崖

- **实时安全基线**：`process_block()` 与 `update()` 热路径确为 **0 堆分配、0 锁**（现已移除同步配置入口，改为控制路径 `prepare_room` 预计算 + 音频热路径 `Room::configure_precomputed` 无分配切换；`Snapshot<9>` 虽安全但 `SeqCst` 每次写入发射 11 条锁总线 store 指令），未发现可达 panic（即使 `m = 1, 2` 极小 SOFA）。
- **数值稳定与 NaN / 次正规数风险**：
  - **有限输入 `NaN` 永久毒化**：`lib.rs:416` 仅判断 `raw_xyz_m.is_finite()`；传入 `[1e308, 0.0, 0.0]` 在 `pose.rs:132` 计算 `2 * (z * a - x * c)` 时溢出为 `Inf`，随即 `0 * Inf = NaN` 永久锁死全引擎状态。
  - **次正规数（Denormals）**：`metrics::Filter`（`f64`，`metrics.rs:4-9`）与 `Crossfeed::low`（`f32`，`crossfeed.rs:17`）无 flush-to-zero 防护，静音衰减期在 x86 触发微码慢路径。
  - **配置校验缺口**：`BinauralConfig::valid()` 漏校验 `brir.decay_trim_s`，允许 `NaN` 或负值传入。
- **160 动态对象 + 12 床声道 @ 48 kHz / 480f（10 ms 周期）CPU 与栈空间悬崖**：

| 性能瓶颈位置 | 复杂度 / 频率 | 10 ms 周期（160 obj + 12 bed）实算开销 | 根因 |
|---|---|---|---|
| `direct_path.rs:65-68` Tap 内循环 Lagrange | $O(K_{\text{direct}} \cdot L \cdot f_s)$ | `K_direct=16` (32 tap) = **4,915 万次/秒**；`K_direct=64` = **1.966 亿次/秒**标量插值（无 SIMD） | 把分数延迟插值写在 `j=0..length` 内循环而非单声道输入端做 1 次 |
| `lib.rs:448-470` 假 Path B 逐对象声部 | $O((K - K_{\text{direct}} + B) \cdot f_s)$ | `144` 溢出 + `11` 床 = `155` 独立 `Voice`（额外 **2,976 万次/秒** Lagrange） | 未使用恒定开销的 $(N+1)^2$ HOA 声场总线 |
| `lib.rs:423-427` & `348-352` 声部表线性扫描 | $O(K \cdot 2786)$ | `rank` **44.5 万次/10 ms** + `route()` 最多 3 轮 **47.6 万次/10 ms** | 2,786 槽位数组无 `slot_id` 索引直查；另含 `O(K^2)` 去重（`L419`） |
| `sofa.rs:135` 线性网格搜索 | $O(K_{\text{direct}} \cdot M)$ | 最高 **52.4 万次点积/10 ms** | 无空间哈希 / 球面 Delaunay 邻接表 |
| `lib.rs:476-544` 三引擎全量无条件执行 | 3× 全算 | `room.add` 恒跑 **1,258 万次双耳 gather/秒** + `cross` + `brir` + 12 路 `f64` K 加权 | 未在非交叉淡化稳态跳过非激活模式 |
| 渲染工作线程热栈帧膨胀 | 每 10 ms 周期 | **`~200 KB` 栈帧**（`binaural.rs:169-175` `88 KB` + `scene_ingest.rs:193-194` `~90 KB` + `lib.rs:411` `22 KB`） | 将 `1376 × 64 B` 等大数组直接放在音频栈上（即使 compact 模式） |

### 2.4 端到端集成审计：Croksor / Zig Scheduler / Schema / WebHost / Telemetry / Frontend / CI

#### 1) 实机只读验证回执（`HEAD 2576ba1`）
| 检查命令 | 执行结果 | 发现摘要 |
|---|---|---|
| `python -B tools/ci/Verify-Candidate.py` | **PASS** | 993 个受管文件，0 问题 |
| `python -B tools/Check-MarkdownEncoding.py .` | **PASS** | 83 份 Markdown，0 异常 |
| `python -B -m unittest discover -s tools/ci -p 'test_*.py' -v` | **PASS** | 10/10 ok |
| `python -B -m unittest discover -s modules/telemetry -p 'test_*.py' -v` | **PASS** | 43/43 ok |
| `npm.cmd run test:offline` (`modules/visualization-frontend`) | **PASS** | 24/24 离线前端套件 ok |
| `python -B -m unittest discover -s modules/croksor -p 'test_*.py' -v` | **FAIL（2/10 失败 — Windows CI 红灯阻断）** | `test_abi_exports.py:29` `AssertionError: 46 != 42`；`L49/52` `AssertionError: 56 != 52`（新增 4 个双耳 C 导出未同步更新断言与 `modules/croksor/README.md:44`）。`Test-Candidate.ps1:260-269` 执行此套件导致 **Windows CI 红灯**，而 Linux `lint.yml` 未跑 `modules/croksor` 因而漏检。 |

#### 2) Croksor 集成与数据主干（`modules/croksor/`）
- **实时信号链路已实证打通**：`native-receiver`（`nsp_receiver_start_priority_leased`）/ `media-foundation`（`SpatialSubmitter` → `ISpatialAudioClient` hook → `native-capture` → `native-receiver`）/ `pcm-capture`（`pcm_ingress.cpp`）→ `nsp_pipeline_submit_input_leased` → `Pipeline` 渲染线程（`packet.rs:1330-1490`，`unified_input::Ingress` + 可选 `joint::Joint` 上混）→ `Backend::Binaural`（`backend.rs:101,212` → `binaural.rs:152-270`）→ `SceneIngest::decode_sources`（`scene_ingest.rs:109-545`）→ `BinauralEngine::process_block` → stereo `output_pool::Block` → MMCSS 写入线程（`packet.rs:1170-1280`）→ `output_pool::Sink::process`（`output_pool.rs:73-102`：stereo `Loudness` + `output_processing::Processor` `output_processing.rs:9185-9770`：TestSignal → Master×Trim×Boost → `EqState` → 65k-tap UPOLS `ConvolverBank` → `delay_frames` → 4× 真峰值限幅器 → 旁路淡化）→ 零拷贝租约输出 WASAPI / ASIO。
- **已核验亮点**：原始 `[f64; 3]` Windows XYZ 坐标（含 $d < 1\text{ m}$ 与负高度）完整穿透至 `binaural.rs:186`（`packet.rs:1768`: `raw-windows-xyz`）；断流淡化、`upmixed_bed`、`NSPO`/`NSPT` 与 ROAR/LIRA/LSAC 一致完好；音频线程读控制态（`Snapshot<16>`/`Snapshot<8>`、`AtomicHeadPoseSlot`、`ConvolutionLiveControl` 原子指针交换 + 控制线程延后回收、`output_processing::LiveControl` 三缓冲）全无锁。
- **关键缺陷清单**：
  1. **【P0 致命崩溃】`8.1.4.4` 扩展静态床位导致渲染线程中止**：`modules/native-receiver/src/lib.rs:155-156` 转发全部 19 个静态位（`2..=524_288`，含 `8192..=131072` 底部与 `BackCenter`），`modules/media-foundation/src/spatial_submit.h:250` 在端点支持时发射 `AudioObjectType_BackCenter`，`modules/pcm-capture/pcm_ingress.cpp:40-108` 将 14–16ch 折叠至 12ch `7.1.4`；而 `packet.rs:264`（`BED_TYPES: [u32; 12]`）、`scene_ingest.rs:24,49,235-237`（`!BED_TYPES.contains(&prop.typ)` → `Err("Unsupported static type")`）与 `binaural.rs:176,228` 硬编码 7.1.4，收到任一 `8.1.4.4` 静态位即致命退出渲染工作线程。
  2. **【P0 安全】3 个 C ABI 导出缺失 `catch_unwind`**：`binaural.rs:378,387,414`（`nsp_pipeline_set_head_pose`、`nsp_pipeline_update_binaural_config`、`nsp_pipeline_binaural_metrics`）未按 `packet.rs` 惯例包裹 `catch_unwind`，任何 Rust panic 跨越 FFI 边界即 UB 崩溃宿主。
  3. **【P0/P1 功能阻断】BRIR `MAX_CONVOLUTION_L1_NORM = 32.0` 误杀真实控制室**：`binaural.rs:139` 调用 `ConvolverBank::from_impulses(&ir, true, 0.0)`，强制执行 `convolution.rs:28,344` 的 `L1 <= 32.0` 校验且无 BRIR 增益归一化旋钮，真实混响尾音密集的 BRIR 会直接报 `ERR_EXCESSIVE_GAIN (-108)` 加载失败。
  4. **无 SOFA/BRIR 热重载**：`binaural.rs:394` 在 `!n.sofa.is_null() || !n.brir.is_null() || (n.mode == 2 && !live.has_room)` 时拒绝实时更新，切换配置必须重启会话。
  5. **头追 FFI 孤岛与未文档化时钟域**：`nsp_pipeline_set_head_pose`（`binaural.rs:378`）仅在 `native.zig:198` 声明包装却全仓无一处调用；`binaural.rs:251-255` 计算 `age_us = qpc_ns().saturating_sub(ts) / 1000`，暗中强制要求 `HeadPose.timestamp_ns` 为 Windows QPC 纳秒时钟却未在 `binaural.zig:58` 或 FFI 文档中声明。
  6. **其余集成细节**：`packet.rs:1753` 与 `host.zig:794` 将双耳 `rendererDelayFrames` 硬编码为 `0`；`packet.rs:2388,2436` AoIP C ABI 仅拦截 `p.notebook_post` 未拦截 `live_binaural`；立体声 `Loudness` 在 `packet.rs:1891` 已启用，但 `desktop_playback.zig:553-556` 限死 WASAPI 且前端未暴露；`modules/croksor/` 对 `Backend::Binaural` 及 4 个新导出有 **0 个 Rust 单测**。

#### 3) Zig Scheduler、Schema 与 Web Host（`modules/zig-scheduler/`）
- **2ch `outputProcessing` 解锁**：已核验在 WASAPI 独占/共享（`wasapi_control.zig:43-45`, `host.zig:697-701,870-873`）与 ASIO 2ch（`host.zig:766-778,875-878`）双路径均已解锁 `trim`、`delayFrames`、`eq` 与 65k-tap UPOLS `convolution`。
- **【P1 事务撕裂】非原子热重载回滚（`host.zig:255-280`）**：`applyLiveDspReload` 先提交 EQ/DSP/卷积，**之后**才调用 `updateBinauralConfig`；若后者失败，EQ/卷积已生效而 `dsp-reload-status.json` 却报告 `applied: false`，造成跨版本分裂状态；且 `host.zig:274` 对 `pipeline.?` 未做空指针检查。
- **遗留 `7.1.4` / `lsac` / `minItems: 8` / `48000` 约束陷阱**：
  - `desktop_playback.zig:549` 与 `playback.schema.json:1262,1265` 将双耳锁死于 `outputLayout == "7.1.4"` 及 `sampleRate == 48000`（阻断 44.1/96 kHz ASIO DAC）；
  - `playback.schema.json:1300-1315` 的 `else` 分支把 `outputProcessing.{trim,delayFrames,mute,invert}` 锁死为 `minItems: 8`，与 `desktop_playback_tests.zig:1009`（2ch WASAPI+LSAC 传统校准）矛盾；Schema 还残留 `sourceChannelIndices.items.maximum: 11`（`L686,1481`）、过期的 ROAR-only `wasapiUpmix` 说明（`L1061`），并错误放行 ASIO 双耳配置 `outputProcessing.loudness`（运行时被 `desktop_playback.zig:554` 拒绝）；
  - `host.zig:632,794` 录制文件名仍硬编码 `roar-714.f32`，`asio-output.json` 写出 `.outputLayout = "7.1.4"` 却配 `.outputChannels = 2`（与 `wasapi_control.zig:103` 的 `"2.0"` 不一致）。
- **`web_host.zig` 错误归因错乱与缺失映射**：
  - `web_host.zig:288`（`WasapiRequiresLsac48000`）与 `i18n-messages.js:814,1751` 仍提示 `"48000 with LSAC enabled"`；
  - `web_host.zig:365-372`（WASAPI 下 `InvalidCalibrationChannelCount`）无条件指向 `"lsac.trim.0"`，哪怕 `renderer == "binaural"`（实际位于 `outputProcessing.*`）；
  - `web_host.zig:437-461`（`InvalidDesktopPlaybackPath`）漏判 `binaural.sofaFile` 与 `binaural.brirFile`，将非法路径错报给 `"bridgeDll"`；
  - `describePlaybackError` 与 i18n 完全缺失 `InvalidBinauralConfig`、`BinauralBrirRequired`、`BinauralConflictsWithLsac`、`BinauralRequiresStereo48000`、`ExternalTrackerUnavailable` 5 个错误码分支。
- **路径安全与 HTTP 端点缺口**：
  - `desktop_playback.zig:551-552` 仅做 `module_guard.validateSafeDrivePath`（拦截相对路径、UNC、`\\?\`、`..`、ADS、NUL），**但缺少**：`.sofa`/`.wav` 扩展名白名单、提权 `host.zig` 读取前的符号链接/联接点终路径核验（`GetFinalPathNameByHandleW`）、`std::fs::read` 前的文件大小硬上限（`convolution.rs:285` 存在大文件 OOM/DoS 风险），且 `binaural.rs:120` 仅检查 `Path::is_absolute()`（直接走 C ABI 可绕过 UNC 限制）。
  - 头追处于硬禁用态（`binaural.zig:32` → `ExternalTrackerUnavailable`，`playback.schema.json:186` `"enabled": {"const": false}`），WebHost 无任何双耳专属 HTTP 路由（实时编辑借道 `POST /api/web/dsp/apply` + `host.zig:191` 100 ms 文件轮询）。
- **【P1 缺失】Windows 11 双重空间化探测为 0**：`audio-backends/`、`wasapi_control.zig`、`web_host.zig` 全仓无任何 `ISpatialAudioClient` 或 `SpatialAudioDeviceConfiguration` 探测逻辑；共享模式 WASAPI 双耳在系统开启 Windows Sonic / Dolby Access / DTS Headphone:X 时会静默发生双重 HRTF 劣化。

#### 4) Telemetry、前端 Observatory 与 CI 覆盖
- **Telemetry（`modules/telemetry/`）**：`service.py:69` 仅在 1 Hz `/v1/routes/native-route/signal-path` 转发 `binauralMetrics`（未进入 10 Hz WebSocket）；`layout_presets.py:70` 支持 `"2.0"`；无任何 `binauralMetrics` 或 `adapter="Binaural"` 单测。
- **Frontend（`modules/visualization-frontend/`）**：
  - **【P1 界面误导】ASIO + Binaural 显示伪 WASAPI 行（`app.js:1049`）**：Signal Path 仅凭 `status?.deviceLayout === '2.0'` 判断是否渲染 WASAPI 行，导致 ASIO+Binaural 会话错误显示 `"WASAPI: Waiting for output"`。
  - **诊断数据丢弃与 Observatory 空白**：`app.js:1003` 仅消费 `binauralMetrics.mode` 拼链条标签，`direct`/`overflow`/`beds`/`fading`/`age_us`/`ild_db`/`ic` 全部被丢弃（**零 Binaspect UI**）；`listener-follow.js` 未接入真实头姿（仍仅做 ±3–4° 合成倾角）。
  - **配置 UX 缺口**：无 `binaural.roomDimsM`、`binaural.drrFrontProtectDb`、`binaural.headTracking`、`outputProcessing.loudness` 控件；SOFA/BRIR 为裸文本框且缺客户端路径预检与 HpTF/AutoEq 预设面板；双耳锁死 48000 Hz 时 `sampleRate` 下拉框仍可编辑。
- **CI 集成测试盲区**：`windows-build.yml`、`Prepare-Windows.ps1`、`Lint-Windows.ps1`、`Test-Candidate.ps1`、`.pre-commit-config.yaml` 与 `AGENTS.md` 均已接入 `binaural-renderer` fmt/clippy/cache/`-Suite Binaural`，但 `modules/croksor`（Rust）、`Test-Scheduler.py`、`Test-WebHostUser.ps1`、`test_service.py` 与 `test-configuration-page.js` 中**针对双耳的集成/DOM 测试均为 0**。

### 2.5 契约测试盲区审计（`tests/phase0_contracts.rs`, `T1–T9` 假绿诊断表）

| 契约编号 | 源码行号 | “假绿（False-Green）”诊断 | 漏检的高危缺陷 |
|---|---|---|---|
| **T1** | `L68-97` | 仅测 6 条坐标正交轴（`±X/Y/Z`，非轴向高阶 SH 项全为 0）及单次 `+90°` Yaw 旋转。 | 漏检斜向高阶 SH 符号、Pitch/Roll、6DoF 坐标系错配、床声道平移坍塌、`AtomicHeadPoseSlot` 边界与 SH 旋转。 |
| **T2** | `L99-167` | **白盒镜像同义反复**：直接拷贝 `Kernel::synthetic` 魔法常数并直调 `hoa_bus::project`；脉冲全落在 block 0 内（`<=449 < 480`）。 | 主动把“中矢面偏左 Bug”与“假 HOA 标量投影”锁死为“正确行为”；从未测跨块尾音衔接或 Top-K 淘汰滞回。 |
| **T3** | `L169-203` | 仅测合成桩（`budget=0` 通过纯粹因为假 Path B 偷跑逐对象延迟线）；忽略低频 ILD，忽略 `az=0°/180°` 与 `el!=0°`。 | 漏检 31.5 Hz `+2.82 dB` 非物理 ILD、中矢面偏左，且把低频 `3a/c` 错误锁死至 `1500 Hz`。 |
| **T4** | `L220-254` | 确实测了 0 dB 下干声 LFE 旁路，但未覆盖非零 `hybrid.lfe_gain_db` 下的 `ReferenceCrossfeed` 与活跃场景叠加。 | 漏检 `ReferenceCrossfeed` 误套 `hybrid.lfe_gain_db`（`lib.rs:505`）与 LFE 增益跳变点击。 |
| **T5** | `L256-288` | 块边界差值阈值 `< 0.36` 高达**峰值信号（`0.6`）的 60%**——剧烈爆音也能绿！仅查慢速 `1.8°/block` 合成运动的 `y[0]-prev`。 | 漏检块内拉链噪声/THD、快速转头、SOFA 3-NN 跳变与直达↔溢出切换爆音。 |
| **T6** | `L290-322` | 仅查简单 2-tap 合成桩在 **2–4 kHz**（`&h[20..=40]`）的平坦度。 | 漏检 `<2 kHz`、`>4 kHz`（耳廓/Lagrange 滚降）、SOFA DTF 均衡，以及晚混响 `IC(f)` 与 Schroeder EDC。 |
| **T7** | `L324-337` | **纯粹同义反复**：`y[..100].all(|x| *x == 0.)` 校验的是测试自己刚 `vec![0.; ...]` 分配、未写入的前 100 个零！ | 从未测逆滤波 EQ 精度、全局缩放导致的通带漂移、10 kHz 断崖与引擎集成。 |
| **T8** | `L339-397` | 800 ms 预热后的稳态噪声 + 1-sample `FixtureRoom`。 | 完全掩盖了瞬态停顿后实时 AGC 压低混响尾音 `-6 dB` 的泵动缺陷，且零覆盖 `Room` 声学。 |
| **T9** | `L399-443` | 零分配仅测 1 对象 / 0 床 / 无 SOFA / 未调用 `Room::configure_precomputed`。 | 漏检 `InvalidConfig`、`InvalidFrameLength`、`InvalidScene` 与 `[1e308,0,0]` 有限输入 `NaN` 毒化。 |

**当前 0% 测试覆盖清单**：`sofa.rs`（整个模块）、`room.rs` 声学指标（RT60、回声密度、分频带 `IC(f)`、`drr_front_protect_db`）、`crossfeed.rs` 传递函数/梳状染色/极性反转、`NearFieldDvf`、真实 BRIR 分块卷积、`BinauralMetrics`（`measured_itd_us_front`、`head_pose_age_us`）及 160 对象实时 CPU 预算。

---

## 3. 业界顶尖开源与生产实现源码级 `web-research` 深度解剖

### 3.1 直达对象 HRIR、纯 Rust SOFA 2.1 / NetCDF-4 与亚样本插值

#### 1) 纯 Rust SOFA 2.1 / HDF5 / NetCDF-4 生态选型（面向 `x86_64-pc-windows-gnullvm`）
经 `impl-fact-check` 对 `docs.rs/crate/sofar/0.4.2/source/Cargo.toml` 与 crates.io API 终裁确认：**`sofar 0.4.2` 本身 100% 纯 Rust（零 C `libhdf5`/`libmysofa`；`libmysofa-sys` 仅存在于 git 仓库的独立 workspace 成员，而非 crate 依赖）**，但其解析器仅支持 `SimpleFreeFieldHRIR` 这一单一约定，且存在 3 处结构性硬伤：`src/hdf/super_block.rs` 写为 `0..3`（Rust 半开区间，排除了 HDF5 v3 superblock）、`src/hdf/data_object.rs` 硬限制 `ohdr_version == 2` 且 `ds.dimensionality <= 3`、`src/sofa/reader.rs` `Hrtf::decode_ir` 硬编码 3D `[M, R, N]`（无法读取 4D `SingleRoomMIMOSRIR (M, R, E, N)`、`MultiSpeakerBRIR` 或 `SimpleFreeFieldHRSOS`）。

| Crate / 仓库 | 版本 / 许可 / MSRV | C 依赖 / Windows `gnullvm` | AES69-2022 `SimpleFreeFieldHRIR` (3D) + `SingleRoomMIMOSRIR` (4D) 适配评估 |
|---|---|---|---|
| **`netcdf-reader` + `hdf5-reader`** (`roteiro-gis/netcdf-rust`) | `0.13.1` / `MIT OR Apache-2.0` / `1.85` (201k/117k dl) | **零 C 依赖**（`flate2` `rust_backend`、`lz4_flex`、`memmap2`） | **首选方案**：原生支持 CDF-1/2/5 + NetCDF-4/HDF5、`DIMENSION_LIST`/`REFERENCE_LIST`、4D `ndarray::ArrayD` hyperslab（`NcSliceInfo`）、deflate/shuffle/fletcher32/lz4/nbit/scaleoffset/szip、fuzz 防环加固。 |
| **`rust-hdf5`** (`physwkim/rust-hdf5`) | `0.8.7` / `MIT` / `1.89` (32k dl) | **零 C 依赖** | 纯 HDF5 备选：支持 v1/v2 B-tree、extensible/fixed array、single chunk、SIMD shuffle/fletcher32，缺 NetCDF-4 维度尺度抽象。 |
| **`hdf5-no-c`** (`eugenehp/hdf5-rs`) | `0.1.3` / `MIT OR Apache-2.0` / `1.85` (3.6k dl) | **零 C 依赖** | 覆盖 superblock v0–v3、OHDR v1/v2、DEFLATE/shuffle/fletcher32/LZF/blosc/zstd，但版本偏早期。 |
| **`hdf5-pure`** | `0.49.0-rc.1` / `MIT OR Apache-2.0` | **零 C 依赖**（`no_std`/WASM） | 候选备选，需实测 4D chunked 性能。 |
| **`sofar`** (`andreiltd/sofar`) | `0.4.2` / `MIT OR Apache-2.0` (52k dl) | 零 C 依赖 | **不足**：`superblock 0..3` 漏 v3、`dimensionality <= 3`、仅 `SimpleFreeFieldHRIR`。 |
| **`rustyhdf5` / `rustyhdf5-netcdf4`** | `1.93.0` / `MIT` (58k / **43 dl**) | 宣称纯 Rust | `netcdf4` 生态极小，仓库 README 404，不推荐。 |
| **`hdf5` / `hdf5-metno` / `netcdf`** | `0.8.1` / `0.15.5` / `0.12.1` | 强依赖 C `hdf5-sys`/`cmake`/`libz-sys` | 破坏 `gnullvm` 零 C 构建链纪律，淘汰。 |
| **`hdf5-rust`** (`jscarr64/hdf5-rust`) | `2.0.0` / `MIT OR Apache-2.0` / **MSRV 1.99** | — | MSRV 高于 Merula 固定工具链 `1.97.1`，淘汰。 |
| **`sofa-rs` / `sofars`** | 404 / `0.6.3` (`MIT`) | — | **命名陷阱**：`sofa-rs` 不存在；`sofars` 为国际天文学联合会（IAU）天文库，非 AES69 SOFA。 |

#### 2) 标杆直达渲染引擎源码解剖与真实上游 Bug
- **`andreiltd/sofar` v0.4.2（`MIT OR Apache-2.0`）**：
  - **值得借鉴的实时架构**（`src/render/realtime.rs`, `convolution.rs`）：`FilterPublisher` / `RealtimeRenderer` 经单槽 latest-wins `Mailbox`（`AtomicPtr<PreparedFilterData>` 原子交换）+ `ringbuf::HeapRb` 退休队列（`RETURN_CAPACITY = 8`）保证音频线程零分配零析构；`Arc::get_mut` 复用 1 份空闲频谱缓存；UPOLS 重叠保留（`realfft` 3.5.0，`partition_len = 256`）每分区仅算一次输入 FFT 供双耳与 active/target 共享。
  - **缺陷与反模式**：① 启用延迟时状态机 `Phase::Warming { remaining }` 必须先等 `max(dL, dR)` 样点才启动交叉淡化，平添头追过渡滞后；② 默认 `CosineSquared`（$\sin^2(\frac{\pi}{2}t)$）为恒幅而非恒功率；③ `PreparedFilter::delay_samples()` 将浮点 ITD **向零截断为整数**。
- **`ValveSoftware/steam-audio`（`Apache-2.0`）**：
  - 非分区 Tukey 窗 OLA（`frameSize + frameSize/4`），8 倍频带 RMS 归一化（`90..5760, ∞ Hz`），实倒谱最小相位（`kMinPhaseMagnitudeThreshold = 1e-5f`）。
  - **2 个真实上游 Bug**（`core/src/core/hrtf_database.cpp`）：① **DC 相位校正漏负号 Bug**——`else if (hrtfPhaseBlended[0] < Math::kPi / 2.0f)` 漏了 `-`，导致 DC 相位位于 `(-π/2, +π/2)` 时错误翻转到 `-π`（整段极性反转！官方被迫默认关闭 `sEnableDCCorrectionForPhaseInterpolation`）；② **`calcSphereITD` 弦长近似偏差**——用 `kHeadSize / 340 ≈ 0.265 ms` 直线差替代 Woodworth 弧长公式（物理值 `0.66–0.73 ms`），且在 `applySpatialBlend` 中用 `floorf` 截断整数延迟。
- **`3DTune-In/3dti_AudioToolkit`（`LGPL-3.0`，严禁拷码，仅净室参考）**：
  - `HRTF.cpp` 实现全库去公共延迟 + Woodworth 公式 $\frac{a}{c}(\theta_i + \sin\theta_i)$ + 4 三角形重心插值；**真实陷阱**：重心坐标做 `trunc(1000 * x) / 1000` 量化并错用 `round(denominator) == 0` 判退化；`ProcessAddDelay_ExpansionMethod` 与 `CWaveguide` 在音频线程动态分配内存并 `catch(std::bad_alloc)`；ITD 仍 `round` 截断为整数。
- **`kcat/openal-soft`（`LGPL-2.0`，严禁拷码，仅净室参考）**：
  - `HrirArray` 按 `[L, R]` 交错 `alignas(16)` 存储（128 tap），`mixer_sse.cpp::ApplyCoeffs` 每条 `__m128` 乘加 2 tap × 2 声道；**真实陷阱**：`mDelays` 虽以 1/4 样本定点存储（`HrirDelayFracBits = 2`），却在 `getCoeffs` 中 `saturating_round<unsigned>(d / 4)` 取整，**四大主流开源引擎（`sofar`/`Steam Audio`/`3DTI`/`OpenAL Soft`）无一例外全部在动态延迟上退化为整数截断！**
- **`leomccormack/Spatial_Audio_Framework`（`ISC` 核验：`saf_utility_dvf.{c,h}`、`saf_utility_filters.h`）**：
  - `saf_utility_dvf.c` 实现 Spagnol et al. (2017) **一阶高架 IIR 滤波器（非双二阶 biquad）**：19 点（10° 步进，同侧角 $\alpha \in [0^\circ, 180^\circ]$）有理多项式查表（参考头径 $a_0 = 0.0875\text{ m}$，实现头径 $a_{\text{head}} = 0.09096\text{ m}$，$c = 343\text{ m/s}$），对归一化距离 $\rho = r / a \ge 1$ 算得 $g_0, g_\infty$（dB）与 $f_c$，经双线性变换得一阶系数：
    $$v_0 = 10^{g_\infty/20},\quad g_{0,\text{mag}} = 10^{g_0/20},\quad \tan F = \tan\!\left(\pi\frac{a_0}{a_{\text{head}}}\frac{f_c}{f_s}\right),\quad a_c = \frac{v_0\tan F - 1}{v_0\tan F + 1},\quad v = \frac{v_0 - 1}{2}$$
    $$b_0 = g_{0,\text{mag}}(v - v a_c + 1),\quad b_1 = g_{0,\text{mag}}(v a_c - v + a_c),\quad a_1 = a_c$$
  - `saf_hrir.c`：`estimateITDs` 采用 750 Hz 二阶 Butterworth LPF（$Q = 0.7071$）互相关并限幅 `±0.7071 ms`；`diffuseFieldEqualiseHRTFs` 按球面积分权重做功率均方根均衡（底噪下限 `1e-5`）。
- **`AudioGroupCologne/SUpDEq`（`Apache-2.0`）**：
  - 刚性球均衡（$N = 44, a = 0.0875\text{ m}$）、OBTA（3 kHz LPF + 10× 上采样 `-20 dB rel` onset 检测）与 **MCA**（仓库中对 Arend et al. 2023 MC-TA 的实际命名）：计算原始与插值 HRIR 的 ERB 听觉带响应（`50 Hz..fs/2`），插值原始 ERB 谱得对侧幅值修正滤镜 `corrFilt = c_ip - c_hrir_ip`（dB），仅在空间混叠频点 $f_A = \frac{N_{\max} c}{2\pi a}$ 之上以 1/3 倍频程渐入，软限幅后默认转**最小相位（`mcMinPhase = true`）**乘回插值 HRTF。

### 3.2 HOA MagLS / BiMagLS / 协方差约束 / 球谐旋转与 Path A↔B 交接

- **`leomccormack/Spatial_Audio_Framework`（核心 `ISC`）**：
  - `saf_hoa_internal.c::getBinDecoder_MAGLS`（L526–624）：硬编码固定 `cutoff = 1.5 kHz`（不随阶数 $N$ 自适应），高频仅拷贝上一频带相位 $\arg(D_{k-1} Y_{na})$ 且**无相位延续 $\Delta\phi$ 外推**，易引发高频群延迟色散；正规方程 $Y_{na} W Y_{na}^T$ 无 Tikhonov 正则，非封闭网格易病态。
  - **【严重上游 Bug】`saf_hoa_internal.c::getBinDecoder_TA`（L499–502）**：高频相位项误写为 `cexpf(crmulf(cmplxf(0.0f, 0.0f), ...))`（虚部为 0，因子恒等于 1），且索引误用 `band_cutoff` 而非 `band`，导致 1.5 kHz 以上既未去 ITD 又冻结幅度谱。
  - `saf_hoa.c::applyDiffCovMatching`（L502–604，经 `impl-fact-check` 确认位于 `saf_hoa.c`）：对 $2 \times 2$ 复协方差矩阵调用无正则 Cholesky `utility_cchol`（高频低能或数值误差易非正定崩溃），且显式**跳过 Nyquist bin**（`band < N_bands - 1`）。
  - `saf_cdf4sap.c`（Vilkamo 2013 协方差域混合）：提供了更稳健的 SVD 平方根路径（特征值钳位 `2.23e-20` / `2.23e-13`，正则化逆阈值 `s_Cx[0] * reg + 2.23e-13f`），最优半酉阵 $P = V \Lambda U^H$、混合阵 $M = K_y P K_x^{-1}$、残差协方差 $C_r = C_y - M C_x M^H$。
  - `saf_sh.c::getSHrotMtxReal`（L585–669）实现 Ivanic-Ruedenberg 实球谐递推旋转（`L <= 10` 全栈数组无堆分配）；`getBinDecoder_SPR` 强制条件数门控 `cond < 100.0f`；`getAllRAD` 固定采用 5100 点 100 阶 t-design。
- **`isaacengel/BinauralSH`（`GPL-3.0`，仅净室参考）**：
  - **BiMagLS（`toSH_BiMagLS.m` + `earAlign.m` + `fromSH.m`）**：编码前先去除球头双耳到达相位 $p_{l,r}(k,\theta,\phi) = k r \cos\gamma_{l,r}$（$r = 0.0875\text{ m}$），大幅降低高频有效 SH 阶数，从而将 MagLS 截止频点提升至 $f_c = \max(3000,\; N c / (2\pi r))$（3–4 阶即可保真 1.5–3.5 kHz 关键定位带）；已知坐标解码时再分别施加双耳几何分数延迟 $\tau_{l,r} = \frac{r}{c}\cos\gamma_{l,r}$。
  - `toSH.m` 在处理前先对 0 阶通道 $H_0$ 居中至 $t=0$（平均相位延迟 `pd_mean`），处理后再还原；支持 4 种阶数 tapering 与 100 阶零相位分频。
  - **2 个真实上游 Bug**：① `toSH_MagLS.m:95` 过渡带斜率写错为 `alpha = 0.5 + k/log(2) * log(f/fc)`（把带宽 `k` 放进了分子！当 `k = 2` oct 时边界越界到 `-1.5..+2.5`，正确应为 `0.5 + (1 / (k * log(2))) * log(f / fc)`）；② `getYinv.m:49` Tikhonov 正则用标量 `(1 + N*(N+1)) * I` 替代了 Duraiswami (2004) 的阶数加权对角阵 `diag(1 + n*(n+1))`，过度压制低阶球谐；`applyCovConst.m` 同样直接调无正则 `chol`。
- **`chris-hld/spaudiopy`（`MIT`）**：
  - `decoder.py::magls_bin`（L1326–1468）实现 **相位延续 MagLS-PC**（Hold/Meyer-Kahlen/Pulkki 2023）：过渡频点代码实为 `N_sph * 600`（注释写 `500`），在截止前 `n_delta = 5` 个 bin 估计相位步进 `delta_phi`（`'avg'` 默认取 0 阶均值 / `'angle'` 逐方向 / `'delay'` 退化传统 MagLS），高频递推 $\phi_k = \arg(Y D_{k-1}) + \Delta\phi$，根除 Zotter/Frank 传统迭代的高频群延迟飘移，末端施加 4-tap 首窗 + 32-tap 尾 Hann 窗。
- **`AOMediaCodec/roar` v1.2.1（`BSD-3-Clause-Clear + AOM Patent License 1.0`，`#![forbid(unsafe_code)]`）**：
  - 依赖极简（`log 0.4`, `realfft 3.5.1`, `rustfft 6.4.1`，`edition = 2024`, MSRV `1.92.0`）。
  - **顶尖纯 Rust 实时工程技巧**：每 SH 通道共享单条输入频域环形历史（立体声融合 `PartitionedFftFilter`，将输入读带宽减半）；核频谱初始化时预乘 `1.0 / fft_size`（2 的幂零尾数损失）；无 `%` 取模的两段连续环形遍历；仅需 **2 次 IFFT**；`AmbisonicRotator` 预计算 `uvw_tables` + `< 1°` 量化跳过 + 每 **`32` samples** 分段 SLERP + `band_scratch` 助自动向量化。
  - **硬局限**：无运行期 MagLS/BiMagLS/DFEQ/DVF 求解器（仅嵌入式 1–4 阶 Rice 压缩静态核）；未利用中矢面对称加速；无直达对象混合通路；增删元素会触发全量 `initialize_dsp()` 重置；且受 `AOM Patent License 1.0` §1.2.1 / §1.3 约束。
- **`tu-studio/IEMPluginSuite`（`GPL-3.0`，仅净室参考）**：
  - **中矢面 Mid/Side 对称加速**：按 $m \ge 0$ 与 $m < 0$ 拆分通道（7OA 为 36 + 28），仅存一份核频谱、2 次 IFFT，末级 `L = M + S, R = M - S`，**频域 MAC 与核内存直接减半**——但必须严格限定在**中矢面对称 HRTF** 下使用，加载非对称个体 SOFA 或 BiMagLS 时必须自动切回 `roar` 式融合双核路径。
- **`thomasdeppisch/eMagLS`（`Chalmers Non-Commercial`，Oculus VR 第三方受益人，严禁商用/拷码）**：
  - 揭露关键 **DC bin `abs()` 陷阱**：对 DC bin 直接做 `abs()` 会破坏实信号极性符号导致低频剧烈畸变，必须使用 `real()`（如 `real(W_MLS(2,:))`）；先用全向群延迟中位数做子采样居中、求得零相位 `W_MLS` 后再还原双耳群延迟差 `grpDR - grpDL`。
- **`ebu/bear`（`Apache-2.0`）**：
  - `visr_bear/src/{top,dsp,panner,gain_calc_hoa}.cpp` 构建 4 路并行汇合架构（`objects_direct`、`diffuse`、`direct_speakers`、`hoa`），对象用 3 阶 Lagrange `PerEarDelay`，HOA 矩阵对 `|x| < 1e-5` 稀疏跳过；最核心贡献是 **`panner.cpp:175-219` 的精确公共延迟对齐**（直达叠加 `decorrelation_delay_`，HOA 叠加 `hoa_delay_`），确保直达/漫射/HOA 波头严格对齐、杜绝交接梳状滤波。

### 3.3 动态外化（SDN / 无染色微型 FDN / DVN）、无尖峰 NUPOLS 与零染色 Crossfeed

- **Scattering Delay Networks — `LIMUNIMI/Real-time-SDN`（`GPL-3.0`，仅净室参考）**：
  - 6 墙节点 + 30 条 `NodeToNode` 波导，一阶反射衰减精确归一化为 `sourceNode = 1/d_sw`、`nodeListener = 1/(1 + d_wl/d_sw)`（乘积精确为 $1/(d_{sw}+d_{wl})$），各向同性散射阵 $S = \frac{2}{N}\mathbf{1}\mathbf{1}^T - I$，3 阶 `invfreqz`（ERB 加权 + `polystab`）拟合 8 倍频程壁面吸收。
  - **严重工程反模式**：在音频回调 `Room::processNodes()` 内直接执行 `invfreqz()`（含 Eigen `partialPivLu`、堆分配与 10 轮 Gauss-Newton）；动态延迟与系数跳变引发失稳，被迫在 30 条波导里塞入 30 个 `Limiter` 掩盖爆炸；`WaveGuide.cpp` 存在不一致距离钳位（`prepare()` 限 `100 m` vs `setDistance()` 限 `173 m`），多声道求和未除声道数。
- **无染色微型 FDN — `gdalsanto/diff-fdn-colorless` & `flamo`（`MIT`）**：
  - 支持 3 类无损正交反馈阵（$SO(N)$ 矩阵指数、Householder、**4 级级联参量幺正散射矩阵** `K = 4, sparsity = 3` + 随机左右分割延迟 `m_L, m_R` 打破金属感同步共振）；损失函数同时最小化单通道与求和输出的频域平坦度 MSE + 稀疏惩罚；由 `absorptionGEQ`（SOS biquad 级联）+ `TC_SOS` 实现精确分频带 RT60 匹配。
- **双耳天鹅绒噪声 — `Ion3rik/dark-velvet-noise-reverb`（`GPL-3.0`，仅净室参考）**：
  - `tMix = 0.11 s`、`nFilter = 10`、`density = 1500 pulses/s`，NNLS 求解滤波器概率 + 贪心抗聚集分配；对脉冲对施加均匀分布双耳 ITD 抖动 $\Delta t_m \sim U[-d/c, +d/c]$，由特征函数 $E[e^{-j2\pi f \Delta t}] = \operatorname{sinc}(2\pi f d / c)$ **零相位失真精确复现各向同性扩散场相干度 `IC(f)`**。
  - **2 个真实上游 Bug**：① `velvetJitter.m:31-38` `elseif (jitter(m) < Td)` 提前吞掉所有负抖动，使紧随其后的负抖动分支成为死代码；② `estimateJitter.m:28` 双边谱构造写为 `2:end` 重复了 Nyquist bin（长度变 `nfft + 1`，应为 `2:end-1`）。
- **混合混响 — `ValveSoftware/steam-audio`（`Apache-2.0`）**：
  - 过渡区按能量守恒 $\sqrt{\alpha}$ 淡出卷积 IR，并采用离线预扣减 `impulseResponse[0][i] -= (1 - sqrt(1-alpha)) * mReverbIR` 抵消运行时叠加的参数化晚混响；晚混响为 16 线 Sylvester-Hadamard FDN + 4 级串联 Schroeder 全通 `{225, 341, 441, 556}`。
  - **4 个真实工程缺陷**：① `hybrid_reverb_estimator.cpp` 在 `rampEnd` 后将所有高阶 SH 通道（`j >= 1`）**硬清零**，晚混响坍缩为单声道全向 `W`，丧失 3D 包围感与 `IC(f)`；② 零状态 `mReverbIR` 预扣减在时变/调制晚混响下无法精确抵消（且含魔法常数 `gain = 16.0f`）；③ `reverb_effect.cpp` 每帧无平滑重算 48 个吸收 biquad、`nextPowerOfPrime` 在 53→2809 剧烈跳跃且调非确定性 `rand()%101`、4 个 Schroeder 全通样点数未按 `fs` 缩放（96 kHz 密度腰斩）；④ `overlap_save_convolution_effect.cpp` 用线性交叉淡化（中点 `-3 dB` 能量凹陷，且遗留 `// fixme: why 2x?`）。
- **Rust NUPOLS 与实测 BRIR — `neodsp/fft-convolver`（`v0.4.0`, `MIT`）& `jaakkopasanen/Impulcifer`（`MIT`）**：
  - `neodsp/fft-convolver`（Rust 2024，`realfft 3.5.0`，`rtsan-standalone 0.3.0`）采用 `head` `[0, B)` / `tail0` `[B, 2B)` / `tail` `[2B, L)` 三段架构 + García (AES 2002) 最优尾部块长公式（$K = 1.5$）；**关键实时缺陷**：`src/two_stage.rs:389-394` 仅增量分摊了 `tail0`，主 **`tail_convolver.process()` 在每满 `B` 样点时单帧同步突跑**，长 BRIR（如 `N=64, B=2048`）将引发周期性 CPU 尖峰与爆音！
  - `Impulcifer` 提供工业级 BRIR 预处理规范：`crop_heads(1 ms)` 保留扬声器延迟并校验左右耳先后顺序 + 半 Hann 淡入；`crop_tails()` 实现完整 Lundeby 噪底/RT60 估计（30 ms 初始窗、末 10% 噪底、回归至 `+10 dB`、每 10 dB 3 窗自适应）+ 1/24-oct 半 Hann 淡出；`adjust_decay` **仅允许向下缩短 RT60**（绝不拉长抬升噪底）。
- **零染色交叉馈送 — `bs2b`（`openal-soft/core/bs2b.cpp`, 单文件 MIT 头）vs 互补 M/S 拓扑**：
  - 源码级分析 + 48 kHz 实算彻底击碎了“BS2B 单声道平坦”的行业误区——6 组预设（`LowC`..`HighEC`）仅在 DC 为 `0.00 dB`，**1 kHz 至 Nyquist 均存在 `-1.20 dB` 至 `-2.15 dB` 单声道高频塌陷**（`LowC -1.53 dB`、`MiddleC -1.81 dB`、`HighC -2.15 dB`、`LowEC -1.20 dB`、`MiddleEC -1.35 dB`、`HighEC -1.53 dB`），因增益归一化 $g = 1/(1 - G_{\text{hi}} + G_{\text{lo}})$ 无法抵消高频 $H_{\text{lo}} \to 0$ 的损失。
  - **超越拓扑**：严格互补 Mid/Side（$M_{\text{out}} = M_{\text{in}}$，单声道 **0.000 dB 纹波、0° 相位差**），仅对 $S$ 施加可调截止（500–700 Hz）与微延迟/全通 ILD+ITD 塑形 $H_S(z)$，配合可选 Baxandall 低频平衡，彻底消灭 BS2B 高频塌陷与 Merula Phase 0 `crossfeed.rs` 的 `+5.26 dB` 梳状峰和极性反转。

### 3.4 个性化、多佩戴鲁棒 HpTF、`Binaspect`、400 Hz 头追线协议与 Win11 双重空间化 API

1. **`jaakkopasanen/AutoEq`（`MIT`）与多夹具目标曲线**：
   - 精确默认工程参数：`20–20000 Hz`、`max_gain = 6.0 dB`、`max_slope = 18.0 dB/oct`、`PREAMP_HEADROOM = 0.2 dB`、PEQ `Q ∈ [0.18248, 6.0]`、Shelf `Q ∈ [0.4, 0.7]`。
   - **可变带宽平滑与耳甲腔保护**：`1/12 oct` 与 `2.0 oct` 双 Savitzky-Golay（`polyorder = 2`）在 **`6–8 kHz`** 通过 `log_f_sigmoid` 平滑过渡（彻底优于 Merula `hptf.rs` 的 10 kHz 阶跃突变）；`concha_interference = True` 在 **`8000–11500 Hz`** 禁用凹陷补偿；PEQ 优化将 `>= 10 kHz` 折叠为均值仅控总能量。
   - **夹具转换资产**：`targets/` 内置 `711 5128 delta.csv`、`Diffuse field 5128.csv`、`LMG 5128 0.6.csv`、`JM-1 with Harman treble filter.csv` 等，支持 B&K 5128 ↔ GRAS 711 统一目标转换。
   - **工程陷阱**：`scipy.signal.minimum_phase` 同态法会将 dB 增益腰斩，AutoEq 必须提前 `fr.raw *= 2`；Merula 自研 Hilbert 最小相位可天然免疫该陷阱。
2. **`pyfar/pyfar`（`MIT`）正则化逆滤波与 8× Hilbert 最小相位**：
   - `RegularizedSpectrumInversion` 实现 Norcross et al. (2006) 正则逆滤波 $S^{-1}(f) = \frac{S^*(f)}{|S(f)|^2 + \beta |\epsilon(f)|^2} D(f)$（支持 `'energy'`/`'max'`/`'mean'` 自适应 $\beta$ 与 $\sqrt{2}f$ 升余弦带限淡出）；
   - `minimum_phase()` 先居中能量再默认 **8× 零填充 FFT** 执行 `-imag(hilbert(log(H), N=n_fft))`（与 `DRC-FIR` 放弃复倒谱改用 Hilbert 同态的工程实践一致），杜绝倒谱混叠；结合 Masiero & Fels (2011) 多次佩戴上包络 $\mu + k\sigma$ 与 Gómez Bolaños et al. (2016) 未平滑 vs 1/2-oct 差值频变正则化，实现“削峰不填深谷、零前振铃”的鲁棒 HpTF 校准。
3. **`QxLabIreland/Binaspect`（`Apache-2.0`, `arXiv:2510.25714`）与 `robaru/bayesian_listener`（`EUPL-1.2`, 仅净室参考）**：
   - `Binaspect` 无需参考 HRTF 即可盲检双耳音频（STFT `win = 4096, hop = 1024`, Hann）：`ITD_spect`/`ITD_hist`（`50–620 Hz`, `±880 µs`, 400 bin）、`ILD_spect`/`ILR_spect`（`1700–4600 Hz`, 有界 `[-1, 1]` + `exponent = 3` 立方锐化）、`ITD_spect_diff`（`1 / 0.00086 * 90` 换算度）。**真实上游 Bug**：`binaspect.py` 写了死掩码 `intensity >= 0.00` / `intensity < 0.0`（幅值和恒 $\ge 0$），静音底噪直接污染谱图——Merula Rust 移植版须替换为 `-35 dBFS` 动态能量门限。
   - `bayesian_listener`（Barumerli 2023/2026）：58 维听觉特征 `[itd, ild, spectral_L(28 ERB 700 Hz–18 kHz), spectral_R(28)]`、64 阶 t-design（2,112 点，~4°）、44 阶 `SHMAX` + Tikhonov 正则与 von Mises–Fisher 运动噪声模型；可净室指导 Merula 离线聚类 SADIE II + HUTUBS 并构建 6–8 轮（~2 分钟）贝叶斯成对 A/B 锦标赛选耳向导。
4. **400 Hz 头部追踪线协议与实时陷阱（经 `impl-fact-check` 字节级终裁）**：

| 协议 / 项目 | 许可 | 传输与字节帧布局（一手核验） | 真实陷阱与 Merula 接入策略 |
|---|---|---|---|
| **`mpollow/CCTrack`** | 主机代码 `MIT`（固件含 LGPL） | USB VID `0x1209` / PID `0xCC3D`（CDC + MIDI）；CDC 帧 `cobs(type:u8 \| payload \| crc16_lo \| crc16_hi) + 0x00`（`CRC-16/CCITT-FALSE`, `poly=0x1021, init=0xFFFF`, LE, `MAX=256`）；`0x01 QUAT` **24 B**：`flags:u8`, `cal_accuracy:u8`, `qw..qz: 4*f32`, `ts_us:u32`, `reserved[2]`，原生 BNO085 **~400 Hz**；MIDI `quat_4cc` 先发 LSB 再发 MSB 原子锁存。 | **首 ~6 帧陈旧帧陷阱**：打开串口前 MCU 持续填满 TinyUSB TX FIFO，宿主 `reset_input_buffer()` 无效，必须按 `ts_us` 步长连续性（≈2.5 ms）或前 50 ms 丢弃陈旧帧。**首选原生协议。** |
| **`supperware/ht-api-juce`** | `MIT` | 硬件原生为 USB-MIDI SysEx（`F0 00 21 42 ... F7`），Windows 单客户端独占，需经 Bridgehead UDP OSC 分发（示例端口 `8000` 末 16 B 四大端 `f32` 四元数或 `/SceneRotator/quaternions`）。 | `HeadMatrix.h` 非原子裸指针交换 + 普通 `bool` 存在 **C++ UB 数据竞争**；Merula 须以原子 seqlock 替代。**二选一原生支持。** |
| **`opentrack/opentrack`** | ISC 式宽松许可 | UDP 默认端口 **`4242`**，固定 **`48` 字节** LE `double[6]`，严格按 `[TX, TY, TZ, Yaw, Pitch, Roll]`（cm / deg）排序；排空缓冲取最新帧，丢弃 `sz != 48` 或 `NaN/Inf`。 | 无时间戳/序号、Pitch ±90° 万向节锁、原实现用 `QMutex`。**作为广泛兼容降级通道。** |
| **`airpods-head-track`** | **无 LICENSE（保留所有权利）** | 蓝牙 L2CAP PSM `0x1001` Apple AACP，依赖未签名内核驱动 `MagicAAP`（需开 `bcdedit /set testsigning on`），硬编码 `roll = 0.0`。 | **商业与合规双重不可用**：严禁抄码，且未签名内核驱动在常规 Win11 不可部署。 |

5. **Windows 11 双重空间化非提权检测 API（Microsoft Learn / `MicrosoftDocs/winrt-api` 终裁）**：
   - **主路径（WinRT `Windows.Media.Audio`，Win10 1809+，无需管理员权限）**：调用 `SpatialAudioDeviceConfiguration::GetForDeviceId(endpointId)` 读取 `IsSpatialAudioSupported` 与 **`ActiveSpatialAudioFormat`**（返回系统实际生效的 GUID 字符串，可能被系统策略覆盖，区别于用户偏好的 `DefaultSpatialAudioFormat`），并订阅 `ConfigurationChanged` 事件；与 `SpatialAudioFormatSubtype` 静态属性（`WindowsSonic`、`DolbyAtmosForHeadphones`、`DolbyAtmosForHomeTheater`、`DolbyAtmosForSpeakers`、`DTSHeadphoneX`、`DTSXForHomeTheater`、`DTSXUltra`）比对。
   - **互补路径（Win32 COM `spatialaudioclient.h`，无需管理员权限）**：通过 `IMMDeviceEnumerator` → `IMMDevice::Activate(ISpatialAudioClient, CLSCTX_INPROC_SERVER)` 调用 **`ISpatialAudioClient::GetMaxDynamicObjectCount(&maxObjs)`**——Microsoft Learn 明确文档化：**该端点关闭或不支持 Windows 空间音效时返回 `0`，开启 Windows Sonic / Dolby Atmos / DTS 时返回 `> 0`**；Win11 Build 22000+ 还可按需查询 `ISpatialAudioClient2`（`GetMaxFrameCountForCategory`、`IsOffloadCapable`）。
   - **必须规避的反模式**：① 切勿调用搜索摘要虚构的 `GetSupportedAudioObjectTypes()`（官方接口不存在）；② 切勿仅凭 `Activate()` 或 `GetNativeStaticObjectTypeMask()` 返回 `S_OK` 判断开启状态（关闭时仍返回 `S_OK` 回退环境）；③ 官方 `Audio Endpoint Properties` 中不存在 Spatial Sound 状态 `PKEY_AudioEndpoint_*`（`Disable_SysFx` 仅管 SysFx），`HKCU\...\SpatialSoundEnabled` 未文档化且非每端点状态。

### 3.5 许可证与合规红线总表（面向 Apache-2.0 的 `creep-crow/Merula`）

| 许可级别 | 项目 / Crate | 精确许可证（一手核验） | Merula 合规边界与使用策略 |
|---|---|---|---|
| **绿灯：直接兼容** | `netcdf-reader` / `hdf5-reader` (`0.13.1`), `sofar` (`0.4.2`), `hdf5-no-c`, `hdf5-pure`, `rustfft`, `realfft` | `MIT OR Apache-2.0` | 可直接作为 Cargo 依赖引入 `modules/binaural-renderer`。 |
| **绿灯：直接兼容** | `ValveSoftware/steam-audio`, `AudioGroupCologne/SUpDEq`, `ebu/bear`, `QxLabIreland/Binaspect` | `Apache-2.0` | 算法、结构与代码可直接参考/移植（保留 NOTICE）。 |
| **绿灯：直接兼容** | `chris-hld/spaudiopy`, `gdalsanto/diff-fdn-colorless` & `flamo`, `neodsp/fft-convolver`, `slundi/rt-fft-convolver`, `holoplot/fft-convolution`, `Impulcifer`, `AutoEq`, `pyfar`, `rust-hdf5`, `CCTrack` (主机代码), `supperware/ht-api-juce` | `MIT` | 可直接参考/移植（保留版权声明）；注意 `CCTrack` 固件端含 LGPL，仅限主机协议。 |
| **绿灯：直接兼容** | `SAF` 核心模块（`saf_hoa`, `saf_sh`, `saf_cdf4sap`, `saf_hrir`, `saf_utility_dvf.{c,h}`, `saf_utility_filters.h`）, `opentrack`, `VNDecorrelate` | `ISC` / `Unlicense` | 核验单文件头确为 `ISC` 可合法移植至 Apache-2.0；**严禁触碰 `SAF` 可选 GPLv2 模块**。 |
| **黄灯：条件兼容** | `AOMediaCodec/roar` (`v1.2.1`) | `BSD-3-Clause-Clear + AOM Patent License 1.0` | 仅在满足 `PATENTS` §1.2.1 声明与 §1.3 专利互惠/防御终止条件时可随 AOM 实现分发；**强烈建议在 `nsp-binaural` 中基于 `rustfft`/`realfft` 纯净室重写架构模式，避免引入专利许可义务**。 |
| **黄灯：单文件核验** | `openal-soft/core/bs2b.cpp` | 仓整体 `LGPL-2.0`；该单文件头为 `MIT` | 无需拷贝代码，直接按互补 M/S 公式纯净室实现更优且零争议。 |
| **红灯：严禁拷码** | `kcat/openal-soft`（仓整体）, `3DTune-In/3dti_AudioToolkit` | `LGPL-2.0` / `LGPL-3.0` | **绝对禁止复制源码或静态链接**；仅允许净室借鉴 SIMD 交错布局与 Woodworth 思路。 |
| **红灯：严禁拷码** | `isaacengel/BinauralSH`, `tu-studio/IEMPluginSuite`, `LIMUNIMI/Real-time-SDN`, `ScatteringDelayNetwork`, `fdnToolbox`, `Ion3rik/dark-velvet-noise-reverb` | `GPL-3.0` | **绝对禁止复制源码或嵌入预烘培核资产**；仅允许依据公开论文公式净室实现。 |
| **红灯：严禁拷码** | `robaru/bayesian_listener` | `EUPL-1.2`（传染性） | **绝对禁止复制源码**；仅净室参考 Barumerli (2023/2026) 58 维特征与聚类范式。 |
| **红灯：严禁商用** | `thomasdeppisch/eMagLS` | `Chalmers Non-Commercial`（第 11 条 Oculus VR 第三方受益人） | **严禁任何商业使用或复制代码**；仅净室遵守 DC `real()` 等通用数学原理。 |
| **红灯：全权保留** | `StarNumber12046/airpods-head-track` | **无 LICENSE**（默认保留所有权利） | **严禁复制代码**，且未签名 `MagicAAP` 驱动不可部署。 |

---

## 4. 超越市面上所有产品的分级改进路线（P0 → P1 → P2 → P3）

Merula 的演进目标不仅是修复 Phase 0 缺陷，而是通过**吸收各大标杆工程的顶尖思想并同时根治它们各自源码里的真实 Bug**（四大引擎整数 ITD 截断、Steam Audio DC 符号 Bug 与单声道 W 晚混响、SAF 固定 1.5 kHz 与未正则 Cholesky、BinauralSH 斜率 Bug、Real-time-SDN 音频线程 Eigen 违规、neodsp 尾部突发尖峰、BS2B 单声道高频塌陷、Binaspect 死掩码），在纯 Apache-2.0 Rust 引擎上实现对商业与开源竞品的全面超越。

### 4.1 P0 — 紧急止血：CI 绿灯、崩溃清零、硬伤修复与测试防假绿（Gate：Loop 4 `IVUmqCctgM0`）

1. **立即修复 Windows CI 红灯与 Croksor 致命崩溃**：
   - 更新 `modules/croksor/test_abi_exports.py`（`42 → 46`、`52 → 56`）及 `modules/croksor/README.md:44`；在 `modules/croksor/` 新增 `Backend::Binaural` 及 4 个 C ABI 导出的 Rust 单元测试。
   - **根除 `8.1.4.4` 静态床位崩溃**：将 `packet.rs:264`、`scene_ingest.rs:24,49,235-237` 与 `binaural.rs:176,228` 从 12 声道 `7.1.4` 扩展支持 `BedChannel` 已定义的全部 **17 声道 `8.1.4.4`**（未知位降级忽略而非中止渲染线程）；同时在 `pcm-capture/pcm_ingress.cpp` 解除 14–16ch 强制 7.1.4 折叠限制（保留 7.1.4 默认兼容）。
   - **安全与数值止血**：为 `binaural.rs:378,387,414` 全部 3 个 C ABI 导出补齐 `std::panic::catch_unwind`；在 `packet.rs:2388,2436` AoIP C ABI 增补 `live_binaural` 守卫；在 `lib.rs:416` 对 `raw_xyz_m` 增加幅值上限检查（拒绝 `|coord| > 1e6 m`）彻底封死 `[1e308, 0, 0]` 引发的 `NaN` 毒化；为 `metrics::Filter` 与 `Crossfeed::low` 增加非正规数归零钳位（`|x| < 1e-24 -> 0.0`）；在 `BinauralConfig::valid()` 补齐 `brir.decay_trim_s` 有限非负校验。
2. **修复 Zig / WebHost / Schema / 前端 P0–P1 集成漏洞**：
   - `host.zig:255-280` 改为**预校验 + 两阶段原子提交/失败回滚**，修复 `pipeline.?` 空指针检查，统一 `asio-output.json` 双耳布局为 `"2.0"`、修正录制命名 `roar-714.f32`；
   - `web_host.zig:288,365-372,437-461` 与 `i18n-messages.js` 修复 LSAC/`bridgeDll` 误归因并补齐 5 个双耳专属错误码的中英映射；
   - `playback.schema.json:1300-1315` 修复 `minItems: 8` 回归（恢复传统 2ch WASAPI+LSAC 兼容）并对齐 `loudness` 约束；
   - `app.js:1049` 将 WASAPI 行门控改为 `status?.outputBackend === 'wasapi'`，根除 ASIO+Binaural 伪 WASAPI 行；
   - 加固 SOFA/BRIR 路径安全：白名单 `.sofa`/`.wav`、读取前经 `GetFinalPathNameByHandleW` 校验解析后终路径、强制文件体积上限（如 `<= 128 MiB`）防止 `convolution.rs:285` OOM、在 `binaural.rs:120` 拒绝 UNC 路径。
3. **清零 Phase 0 明显声学硬伤、热栈压迫与假绿测试**：
   - 修正 `hrtf.rs:10-22` 与 `hoa_bus.rs:34-36` 的中矢面反对称 Bug（对称仰角/前后项不得进入 `[+shade, -shade]`）；
   - 修正 `pose.rs:124-139` 将 `pos_xyz_m` 先转 R/F/U 再做 6DoF 平移，床声道强制按远场纯方向处理（不随平移翻转）；
   - 修正 `crossfeed.rs`（替换为零染色互补 M/S 原型，禁止 `feed > 1` 极性反转与同侧延迟梳状峰）及 `lib.rs:505`（`ReferenceCrossfeed` 不误套 `hybrid.lfe_gain_db`）；
   - 取消 `lib.rs:508-521` 的实时 AGC（改用静态标定偏移增益，杜绝混响压尾 `-6 dB`），将模式切换淡化改为 **20 ms（960 样点）等功率 $\cos/\sin$**，并把 `88 KB + 90 KB + 22 KB` 热栈大数组移入预分配结构体成员，稳态仅执行当前激活模式引擎；
   - 全面重写 `tests/phase0_contracts.rs` 中的 `T1–T9`（消除白盒镜像、将 `T5` 爆音门限收紧至物理斜率/THD、将 `T7` 改为真脉冲零前振铃与 EQ 精度校验、补齐 `sofa.rs` / `crossfeed.rs` / `NaN` 毒化用例）。
4. **P0 退出门控**：`Test-Candidate.ps1 -Suite All` 全绿（含 `modules/croksor/test_abi_exports.py` 10/10）、`Lint-Windows.ps1` 0 警告、`Verify-Candidate.py` 0 问题、热栈 `< 16 KB`、零假绿断言。

> **验收口径修订。** 本节及后续阶段按[架构 §7](./ARCHITECTURE.md)执行。频带级感知预算、正确性约束与诊断分开。保留早期单音、未平滑峰值和时序结果，避免为单一读数牺牲整体听感或实时性。

### 4.2 P1 — 核心空间与定位主权（Owning Stitch Loop 1：`zpm0_WtiI6Y`）

1. **纯 Rust AES69-2022 SOFA 2.1 加载层（`modules/binaural-renderer/src/sofa.rs`）**：
   - 以 **`netcdf-reader 0.13.1`**（`MIT OR Apache-2.0`，关闭多余特征，零 C 依赖）替换受限的 `sofar` 内部 HDF5 解析器，一次打通 **`SimpleFreeFieldHRIR`（3D）** 与 **`SingleRoomMIMOSRIR`（4D `(M, R, E, N)`）**；
   - 完整尊重 `ListenerView:Type`（球坐标/笛卡尔）、`ListenerUp`、`ListenerPosition`、全形状 `Data.Delay`（`I×1`、`I×R`、`M×1`、`M×R`）、`ReceiverPosition` 左右耳序与 `SourcePosition:Units`（度/弧度）；
   - 控制线程集成纯 Rust 重采样（`rubato` 支持 44.1 / 48 / 96 kHz，同步解除 `desktop_playback.zig:549` 与 Schema 的 48000 Hz 锁死）并复用单个 `FftPlanner`；
   - 离线自动计算球面 Voronoi 积分权重（$\sum w_i = 4\pi$）+ 750 Hz 2 阶 Butterworth LPF 互相关 / 10× `-20 dB rel` onset 提取精确亚样本 TOA/ITD + 正交 `DTF = HRTF / CTF` 分解 + **SUpDEq/MCA（`Apache-2.0`）最小相位对侧幅值修正**（$f > f_A$ 渐入、软限幅，在留出方向上复测对侧耳幅度和时差，报告补点前后的误差）。
2. **Path A 直达前景对象超低延迟 SIMD 核（`hrtf.rs`, `direct_path.rs`）**：
   - **分数延迟移出内循环。** 从 32 抽头内循环改为每个输入样点对所需的每个耳延迟计算一次。以三阶 Thiran 全通和对称基延迟 `base ± 0.5 * itd` 保持穿越中线时的连续性。>90% 是重复延迟运算的削减目标。全通的单位幅度适用于静态系数。另测运动误差、群延迟和整块渲染时间。
   - 球面插值升级为离线预构 **Spherical Delaunay 三角剖分 + $O(1)$ 查表重心插值**（零邻居跳变、保凸）；
   - 最小相位 DTF 核（64–128 tap，保留完整耳廓/躯干分辨率）按 `[L, R]` 交错对齐，采用纯净室 SIMD 直卷积（AVX2/SSE 自动向量化或 `wide`/`pulp`）；
   - 移植 `SAF`（`ISC`）**一阶 Spagnol (2017) 近场 DVF 高架 IIR**，按用户 `head_radius_m` 参数化 `a_head` 并做每块系数平滑，完整覆盖 $d < 1.0\text{ m}$ 近场声学；
   - 将 2,786 槽位线性扫描改为 **$O(1)$ `slot_id` 索引表**，Top-K 选择增加 `>= 50 ms` 能量积分时间滞回。用反复越过排名边界的短促信号检查抖动，另测退场和显式改 K 的响应。
3. **Path B 真实 3OA/4OA AmbiX MagLS-PC / BiMagLS + SVD CovConst 总线（`hoa_bus.rs`）**：
   - 真正建立 $(N+1)^2$（3OA = 16ch / 4OA = 25ch）连续 HOA 声场总线，消除假 Path B 的 155 个独立声部；
   - **纯 Rust 加载期求解器**：
     - 0 阶相位延迟居中 $t = 0$ + 阶数自适应过渡频点 $f_c = \max\!\left(1000,\; \min\!\left(f_s/2,\; \frac{N c}{2\pi r}\right)\right)$ + **修正过渡带斜率** $\alpha(f) = \operatorname{clamp}\!\left(0.5 + \frac{\ln(f/f_c)}{k \ln 2},\; 0,\; 1\right)$ + **`spaudiopy` 式 5-bin 相位延续 $\Delta\phi$**（MagLS-PC）+ 阶数加权 Tikhonov 正则 `diag(1 + n(n+1))`（`cond < 100`）+ **DC `real()` 与 Nyquist 实数约束**（规避 eMagLS DC 陷阱与 SAF 跳过 Nyquist 缺陷）；
     - 针对已知离散床/溢出方向提供 **BiMagLS 双球谐总线模式**（去除 $e^{-j k r \cos\gamma_{l,r}}$ 并将 $f_c$ 提升至 $\max(3000,\; N c / (2\pi r))$，3–4 阶即可保真 1.5–3.5 kHz 核心定位带）；
     - 放弃脆弱无正则 Cholesky，采用 **$2 \times 2$ 复 Hermitian SVD 平方根协方差约束**（特征值下限 $\lambda_{\min} = 10^{-6}\lambda_{\max} + 10^{-12}$，覆盖全频含 Nyquist）。
   - **纯 Rust 实时解码与旋转**：采用 `realfft`（零取模两段环形缓冲 + 预烘焙 `1/fft_size` + 仅 2 次 IFFT）；**运行时对称分派**——对称 HRTF 自动走 IEM 净室 Mid/Side 折叠（MAC 与核内存减半），非对称个体 SOFA / BiMagLS 自动切至 `roar` 净室融合立体声双核；Ivanic-Ruedenberg SH 旋转预计算 `uvw_tables` + 每 32 samples 分段 SLERP + `|R_ij| < 1e-5` 稀疏跳过。
4. **Path A ↔ Path B 相位相干无痕交接**：
   - 统一全局参考延迟 $\tau_{\text{ref}} = \max(\bar{\tau}_A, \tau_{\text{decorr}}, \bar{\tau}_B)$，两通路汇合前补齐残余延迟至误差 `< 0.05` sample；共享同一目标 HRTF 与头径 $r$；跨通道路由切换使用 32–64 ms 等功率 $\cos/\sin$ 交叉淡化 + `>= 50 ms` 滞回。
5. **P1 定量验收门控与算力预算**：`G1`（`< 1e-6`）、`G2`（`< -110 dB`，LFE 串扰 `-∞ dB`）、`G3`（**`31.5–1500 Hz` ITD 误差 `< 20 µs`**，零 `< 200 Hz` 单声道塌陷）、`G4`（按[架构 §7.1](./ARCHITECTURE.md)更新验收口径，运动及交接逐耳 1 ERB 频带额外衰减 `< 1.5 dB`，单频窄谷独立记录，无拉链噪声）、`G5`（2–4 kHz 以 13 个 1 ERB 频带验证 DFEQ 绝对偏差 `≤ 1.5 dB`）；160 动态对象 + 17 床 @ 48 kHz / 480f 单核耗时 **`< 2.0 ms`（CPU 占比 `< 20%`）**。

### 4.3 P2 — 动态外化、限时 BRIR 卷积、400 Hz 头追与 Win11 熔断（Owning Stitch Loop 2：`HqZTNO6vfrA`）

1. **模式 1 — 互补 M/S Crossfeed（`crossfeed.rs`）**：
   - 设计上保持 $M_{\text{out}} = M_{\text{in}}$。用相同左右声道输入对照对齐的单位传输，报告幅相残差并用错误增益、反相和延迟反例验证检出能力。显示为 0.000 dB 可能只是舍入，频谱零点也没有稳定相位。仅对 $S$ 施加可调 500–700 Hz 一阶或二阶 ILD 滤波、最小相位或全通微延迟（`150–300 µs`）及可选 Baxandall 低频平衡。LFE 独立旁路。
2. **Path C 三轨动态物理外化引擎（`room.rs`）**：
   - **轨 1（直达声保护）**：保留 $\ge 1\text{ ERB}$ 精细耳廓谱，并将 `drr_front_protect_db` 改在**世界/源坐标系**计算（消除转头时的全局混响音量泵动）。
   - **轨 2（`0–50 ms` RT 安全 6 墙 1 阶 SDN）**：精确合成 6 面墙 1 阶镜像反射（$1/(d_{sw}+d_{wl})$）+ 可控 2 阶各向同性散射；壁面采用 1–2 阶最小相位吸收 IIR，系数全部在**控制线程**按房间材质/尺寸预计算并经原子快照推送至音频线程，音频线程仅执行逐样点系数斜坡 + Thiran 分数延迟（**零音频线程 `invfreqz`、零 30 限幅器黑客手段**），并完整受 3DoF/6DoF `HeadPose` 旋转驱动。
   - **轨 3（`> 50 ms` 无染色 Scattering-FDN + 双耳 DVN `IC(f)`）**：采用离线 `flamo`/`diff-fdn-colorless`（`MIT`）风格优化好的 **8–16 线 4 级级联参量幺正散射矩阵**（常量表固化，杜绝 `rand()` 与 `nextPowerOfPrime` 跳跃，延迟与扩散全通严格按 `fs` 毫秒缩放）；输出 4ch FOA / 双耳解相关尾音并融合低开销 **1500 pulses/s Binaural Dark Velvet Noise**（施加 $\Delta t_m \sim U[-d/c, +d/c]$ 抖动，修复上游 `velvetJitter.m` 死分支与 `estimateJitter.m` Nyquist 重复 Bug），在无头各向同性夹具的 `500 Hz–8 kHz` 检查 $\mathrm{IC}(f) \approx \operatorname{sinc}(2\pi f d_{\text{ear}}/c)$；跨越混合时间 $t_m$ 采用实时态等功率交叉淡化，淘汰 Steam Audio 脆弱的 `mReverbIR` 预扣减与单声道 W 晚尾。
3. **模式 3 — 多级 NUPOLS 实测控制室 BRIR（`brir.rs` / `convolution.rs`）**：
   - 基于 `realfft` 实现多级非均匀分块卷积（`64 / 512 / 4096`）。将长尾 FFT、复数乘加和 IFFT 分摊到多个头部回调或无锁后台槽。检查每个分区是否在输出需要之前完成，覆盖 480 帧回调的 128 个相位和分区同时触发的情况。报告最慢块和队列余量，避免为追求耗时曲线平坦而额外消耗算力。
   - `MeasuredRoom` 直接接收完整 **17ch 床 + 虚拟扬声器重投影对象**（而非预混 2ch 立体声），原生加载 **Impulcifer 32-bit 多通道 WAV** 与 **SOFA `SingleRoomMIMOSRIR`**，内建 Lundeby 仅向下 `decay_trim_s` 与头尾半 Hann 窗，支持基于能量/RMS 的自动归一化替代硬编码 `MAX_CONVOLUTION_L1_NORM = 32.0` 拒收；支持控制线程异步烘焙 + 无锁原子指针热切换 + 20 ms 等功率淡化（免重启切换 SOFA/BRIR）。
4. **400 Hz 无锁四元数头追总线（`pose.rs` + `modules/zig-scheduler/`）**：
   - 打通 `nsp_pipeline_set_head_pose` 实时调用链，在 FFI 头文件与 `binaural.zig` 显式文档化 QPC 纳秒时钟域；保留 `Snapshot<9>` 的一致性约束。若考虑从 `SeqCst` 改为 `Acquire`/`Release`，先证明快照不撕裂并测量并发负载下的实际收益。
   - 原生支持 **CCTrack USB-CDC（COBS + CRC-16/CCITT-FALSE，24 B `QUAT` 帧 + 按 `ts_us` 丢弃前 6 帧陈旧帧）**、**Supperware USB-MIDI SysEx / Bridgehead OSC** 与 **OpenTrack UDP 4242（48 B `f64[6]`）**，统一归一化为单位四元数；
   - 实现 `flags` bit 2 相对归零 $q_{\text{rel}} = q_{\text{zero}}^* \otimes q_{\text{cur}}$、角速度阻尼前馈预测（硬限 `<= 15 ms` 防眩晕）与 480f 块内 `4 × 120f`（`2.5 ms`）子块 SLERP 刷新，锁定端到端运动到声音延迟 **`< 10–15 ms`**（WASAPI Exclusive `128f`）。
5. **Windows 11 双重空间化主动熔断检测器（`modules/audio-backends/` + `wasapi_control.zig` + `web_host.zig`）**：
   - 在 WASAPI 初始化与设备变更回调中双路探测：主调用 WinRT `SpatialAudioDeviceConfiguration::GetForDeviceId(endpointId)` 读取 `ActiveSpatialAudioFormat` 并订阅 `ConfigurationChanged`，辅调用 Win32 `ISpatialAudioClient::GetMaxDynamicObjectCount(&maxObjs)`（`> 0` 即激活）；
   - 一旦检测到 Windows Sonic / Dolby Atmos for Headphones / DTS Headphone:X 激活，立即推送高优先级状态至 Web Portal 与托盘告警，提供一键切换 WASAPI 独占或自动切至透传保护模式。
6. **P2 定量验收门控**：`G6`（`500 Hz–8 kHz` 理想无头合成场有符号 `IC(f)` 对 `sinc` 的 RMS 偏差 `< 0.15`，有头或实房使用对应参考，平滑夹具跨 $t_m$ 的短时频带能量偏差 `< 0.5 dB`，验证丢失与重复）、`G7`（三模式 BS.1770 集成响度差 `≤ 0.5 LU`，真峰值重建率至少 192 kHz，输出 `≤ -1.0 dBTP`）、`G8`（1,000 块压力零 alloc/dealloc/lock）、NUPOLS 不超实际期限，P99.9/均值 1.3 为诊断参考、运动到声音延迟 `< 15 ms`。

### 4.4 P3 — 个性化、多佩戴鲁棒 HpTF 与 Observatory 体验（Owning Stitch Loop 3：`RKawVBD_8hk`）

1. **多佩戴鲁棒 L0/L1 HpTF 校准引擎（`hptf.rs` + `output_processing`）**：
   - 将 `hptf.rs` 正式接入控制线程固件烘焙并输出至既有 2ch 65k-tap UPOLS `output_processing::Processor`；
   - 集成 AutoEq MIT 规则与夹具补偿表（**B&K 5128 ↔ GRAS 711**、`JM-1`、`LMG 5128 0.6`），以 `6–8 kHz` 对数 sigmoid 过渡替代 10 kHz 突切（`1/12 oct → 2.0 oct` Savitzky-Golay）、`8–11.5 kHz` 耳甲腔干涉保护、`18 dB/oct` 双向斜率限幅；
   - L1 实测支持 5 次摘戴计算上包络 $\mu + k\sigma$ + Gómez Bolaños (2016) 未平滑 vs 1/2-oct 差值频变正则化 + Norcross `RegularizedSpectrumInversion` + `pyfar` 范式 **8× 零填充 Hilbert 最小相位转换**（无旧尾音时声明起点前的非预期峰值相对输入 `≤ -120 dB`，另报主峰前能量占比、窄谷提升硬顶 `<= +6 dB`、并保持 `1 kHz` 通带单位增益不偏移）。
2. **2 分钟贝叶斯驱动 A/B 锦标赛 HRTF 选择向导**：
   - 离线采用 Barumerli 58 维听觉特征（ITD + ILD + 28 ERB 双耳谱）与 44 阶 `SHMAX` + 2,112 点 t-design 对 SADIE II（Apache-2.0）与可选 HUTUBS 聚类建树；在线通过 6–8 轮（~2 分钟）宽带 + 仰角/前后成对 A/B 淘汰收敛个体 HRTF。
3. **纯 Rust 实时 `Binaspect` 遥测与 Observatory 3D 头姿 UI**：
   - 在 `modules/binaural-renderer` / `modules/telemetry` 移植 `Apache-2.0` 的 `Binaspect` 盲诊断引擎（以 `-35 dBFS` 动态能量门限修复上游死掩码 Bug），通过 **10 Hz WebSocket** 推送 `ITD_hist`、`ILR_hist`、`ITD_spect_diff` 及完整 `binauralMetrics`（`direct`/`overflow`/`beds`/`fading`/`age_us`/`ild_db`/`ic`）；
   - 将实时 `HeadPose` 四元数接入 `listener-follow.js`（`directPose` 覆盖模式），在 WebGL2 Observatory 实时渲染 3D 听者头姿与 Binaspect 声像方位分布；
   - 补齐配置 UI（`roomDimsM`、`drrFrontProtectDb`、`headTracking`、`outputProcessing.loudness`、客户端路径校验、HpTF/AutoEq 预设与双耳采样率联动）与完整 EN/ZH i18n、WCAG 2.2 AA 对比度及端到端 DOM/Playwright/Python 集成测试。
4. **P3 定量验收门控**：`G5`（L1 逆 FIR 验证因果起点、最小相位、独立卷积参考和五次佩戴留一，提升 `≤ +6.05 dB`，1 kHz 数字锚点绝对偏差 `< 0.2 dB`）、`G9`（对有真值的轨迹和 `aom-roar` 3OA 基线比较误差、前后混淆及覆盖率，峰宽仅作诊断）、`test-i18n.js` / `test-contrast.js` / `test-configuration-page.js` 全绿，完成 BS.1116-3 / MUSHRA 受控盲听验收。

### 4.5 升级任务 → Stitch Loop 归属、目标文件与验收门控映射总表

| 优先级 | 核心升级项 | 负责 Stitch Loop | 目标仓库文件（`d:\merula`） | 定量门控 / 预算目标 |
|---|---|---|---|---|
| **P0** | 修复 `test_abi_exports.py` CI 红灯、补齐 Croksor Rust 单测与 `catch_unwind` | Loop 4 `IVUmqCctgM0` | `modules/croksor/test_abi_exports.py`, `README.md`, `src/render/binaural.rs`, `src/packet.rs` | Windows CI 100% 绿灯；0 未保护 FFI panic |
| **P0** | 支持 17ch `8.1.4.4` 床位防崩溃、封死 `NaN` 毒化、消除 `200 KB` 热栈与假绿 `T1–T9` | Loop 4 `IVUmqCctgM0` + Loop 1 `zpm0_WtiI6Y` | `modules/croksor/src/input/scene_ingest.rs`, `modules/binaural-renderer/src/{lib,pose,hrtf,hoa_bus,crossfeed}.rs`, `tests/phase0_contracts.rs` | `8.1.4.4` 0 崩溃；`[1e308,0,0]` 返回错误不毒化；热栈 `< 16 KB`；中矢面 ILD `< 0.01 dB` |
| **P0** | `host.zig` 原子热重载、`web_host.zig` 错误归因、Schema 回归、路径安全、ASIO 伪 WASAPI 行修复 | Loop 4 `IVUmqCctgM0` | `modules/zig-scheduler/{host,web_host,desktop_playback}.zig`, `playback.schema.json`, `modules/visualization-frontend/{app,i18n-messages}.js` | 失败重载 0 状态撕裂；符号链接/超限文件拦截；0 误归因 |
| **P1** | 纯 Rust `netcdf-reader` SOFA 2.1（3D+4D）+ `rubato` 多采样率 + Voronoi DTF + SUpDEq/MCA | Loop 1 `zpm0_WtiI6Y` | `modules/binaural-renderer/{Cargo.toml,src/sofa.rs}`, `modules/zig-scheduler/desktop_playback.zig` | 兼容 SADIE II/HUTUBS/MIMO SRIR；44.1/48/96 kHz 全通 |
| **P1** | Path A 单次 Thiran 分数延迟 + Delaunay 重心 + SIMD 交错直卷积 + SAF 1 阶 Spagnol DVF + $O(1)$ 声部表 | Loop 1 `zpm0_WtiI6Y` | `modules/binaural-renderer/src/{hrtf,direct_path,lib}.rs` | `G3` ITD `< 20 µs` (`31.5–1500 Hz`)；`G4` 运动与交接的 1 ERB 频带额外衰减 `< 1.5 dB`；160 对象与 17 床单核 `< 2.0 ms/10 ms` |
| **P1** | Path B 3OA/4OA MagLS-PC / BiMagLS + SVD CovConst + M/S 对称加速 + Ivanic-Ruedenberg 旋转 + A↔B 延迟对齐交接 | Loop 1 `zpm0_WtiI6Y` | `modules/binaural-renderer/src/{hoa_bus,lib}.rs` | `G1 < 1e-6`；`G2 < -110 dB`；`G5` DFEQ 2–4 kHz 的 13 个 1 ERB 频带绝对偏差 `≤ 1.5 dB`；A↔B 对齐 `< 0.05` sample |
| **P2** | 互补 M/S Crossfeed + RT 安全 6 墙 SDN + 8–16 线 Scattering-FDN + Binaural DVN（分头模核对有符号相干） | Loop 2 `HqZTNO6vfrA` | `modules/binaural-renderer/src/{crossfeed,room,lib}.rs` | 单声道互补性对拍，理想无头场 `G6` 相干 RMS 偏差 `< 0.15`，平滑参考的接缝带能量偏差 `< 0.5 dB` |
| **P2** | 按实际期限分摊 NUPOLS BRIR（Impulcifer WAV + 4D SOFA + Lundeby + 无锁热重载） | Loop 2 `HqZTNO6vfrA` | `modules/binaural-renderer/src/{brir,lib}.rs`, `modules/croksor/src/render/binaural.rs`, `modules/croksor/src/dsp/convolution.rs` | 核对实际期限、无掉块和全分区重合，P99.9/均值另报；`G7` 两两响度差 `≤ 0.5 LU` / `≤ -1.0 dBTP`；`G8` 0 alloc/lock |
| **P2** | 400 Hz CCTrack/Supperware/OpenTrack 原子四元数总线 + 120f SLERP + Win11 双重空间化主动熔断 | Loop 2 `HqZTNO6vfrA` | `modules/binaural-renderer/src/pose.rs`, `modules/audio-backends/src/wasapi_pool.cpp`, `modules/zig-scheduler/{binaural,wasapi_control,web_host}.zig` | 指定配置实测运动到声音 `< 15 ms`，优选 `< 10 ms`；Win11 受测 Sonic/Atmos/DTS 开启态全部告警，关闭态无误报，未知态单列 |
| **P3** | L0/L1 多佩戴 `mu+k*sigma` + Gómez Bolaños + 8× Hilbert HpTF + 5128↔711 + 2 分钟贝叶斯 A/B 选耳 | Loop 3 `RKawVBD_8hk` | `modules/binaural-renderer/src/hptf.rs`, `modules/visualization-frontend/configuration*.js` | `G5` 声明到达前泄漏相对输入 `≤ -120 dB`、提升 `≤ +6.05 dB`、1 kHz 数字锚点绝对偏差 `< 0.2 dB` |
| **P3** | 纯 Rust `Binaspect` 10 Hz 遥测 + Observatory 3D 头姿 + 完整配置 UX 与自动化集成测试 | Loop 3 `RKawVBD_8hk` | `modules/binaural-renderer/src/metrics.rs`, `modules/telemetry/service.py`, `modules/visualization-frontend/{app,listener-follow,configuration}.js` | `G9` 对拍定位真值与 3OA 基线，报告方向偏差、混淆和覆盖率；EN/ZH 100% 对齐；WCAG 2.2 AA；端到端 DOM 绿灯 |

---

## 5. 依据（均已抓取核验）

### 5.1 本地审计仓库快照与代码依据（`HEAD = 2576ba1`）
- `modules/binaural-renderer/src/{scene.rs,pose.rs,sofa.rs,hrtf.rs,direct_path.rs,hoa_bus.rs,room.rs,crossfeed.rs,hptf.rs,metrics.rs,lib.rs}`、`tests/phase0_contracts.rs`、`Cargo.toml`、`Cargo.lock`
- `modules/croksor/src/packet.rs`、`src/input/{capture_input.rs,scene_ingest.rs}`、`src/render/{backend.rs,binaural.rs,olr_input.rs}`、`src/dsp/{convolution.rs,output_processing.rs}`、`src/output/output_pool.rs`、`test_abi_exports.py`、`README.md`
- `modules/native-receiver/src/lib.rs`、`modules/media-foundation/src/spatial_submit.h`、`modules/pcm-capture/pcm_ingress.cpp`
- `modules/zig-scheduler/{host.zig,web_host.zig,desktop_playback.zig,desktop_playback_tests.zig,wasapi_control.zig,binaural.zig,native.zig}`、`playback.schema.json`
- `modules/telemetry/{service.py,layout_presets.py}`、`modules/visualization-frontend/{app.js,configuration.js,configuration-model.js,i18n-messages.js,listener-follow.js}`
- `tools/ci/{Verify-Candidate.py,Test-Candidate.ps1,Lint-Windows.ps1,Prepare-Windows.ps1}`、`tools/Check-MarkdownEncoding.py`、`.github/workflows/windows-build.yml`

### 5.2 开源实现一手源码（GitHub Raw HTTP 200 核验）
- **Slice 1（直达 HRIR / SOFA / DVF / MCA）**：
  - `andreiltd/sofar` (`v0.4.2`, `MIT OR Apache-2.0`): `https://raw.githubusercontent.com/andreiltd/sofar/main/Cargo.toml`, `src/render/{realtime.rs,convolution.rs,plan.rs,filter.rs}`, `src/sofa/{reader.rs,interpolate.rs}`, `src/hdf/{super_block.rs,data_object.rs,btree.rs,parser.rs}`, `https://docs.rs/crate/sofar/0.4.2/source/src/sofa/validate.rs`
  - `ValveSoftware/steam-audio` (`Apache-2.0`): `https://raw.githubusercontent.com/ValveSoftware/steam-audio/master/core/src/core/{binaural_effect.cpp,hrtf_database.cpp,overlap_add_convolution_effect.cpp,hybrid_reverb_effect.cpp,hybrid_reverb_estimator.cpp,reverb_effect.cpp,overlap_save_convolution_effect.cpp}`
  - `3DTune-In/3dti_AudioToolkit` (`LGPL-3.0`): `https://raw.githubusercontent.com/3DTune-In/3dti_AudioToolkit/master/3dti_Toolkit/BinauralSpatializer/{SingleSourceDSP.cpp,HRTF.cpp,UPCAnechoic.cpp}`, `Common/{Delay.cpp,Waveguide.cpp}`
  - `kcat/openal-soft` (`LGPL-2.0`; `core/bs2b.cpp` `MIT` header): `https://raw.githubusercontent.com/kcat/openal-soft/master/core/{hrtf.cpp,hrtfstore.hpp,bs2b.cpp}`, `core/mixer/{hrtfbase.hpp,mixer_sse.cpp}`
  - `leomccormack/Spatial_Audio_Framework` (`ISC` core): `https://raw.githubusercontent.com/leomccormack/Spatial_Audio_Framework/master/LICENSE.md`, `framework/modules/{saf_utilities/saf_utility_dvf.c,saf_utilities/saf_utility_dvf.h,saf_utilities/saf_utility_filters.h,saf_hrir/saf_hrir.c,saf_hoa/saf_hoa.c,saf_hoa/saf_hoa_internal.c,saf_sh/saf_sh.c,saf_sh/saf_sh_internal.c,saf_cdf4sap/saf_cdf4sap.c}`
  - `AudioGroupCologne/SUpDEq` (`Apache-2.0`): `https://raw.githubusercontent.com/AudioGroupCologne/SUpDEq/master/{supdeq_interpHRTF.m,supdeq_getEqDataset.m}`
- **Slice 2（HOA MagLS / BiMagLS / SH 旋转 / 混合交接）**：
  - `isaacengel/BinauralSH` (`GPL-3.0`): `https://raw.githubusercontent.com/isaacengel/BinauralSH/main/core/{toSH_MagLS.m,toSH_BiMagLS.m,earAlign.m,applyCovConst.m,getTaperWin.m,getYinv.m,toSH.m,fromSH.m}`
  - `chris-hld/spaudiopy` (`MIT`): `https://raw.githubusercontent.com/chris-hld/spaudiopy/master/spaudiopy/decoder.py`
  - `AOMediaCodec/roar` (`v1.2.1`, `BSD-3-Clause-Clear + AOM Patent 1.0`): `https://raw.githubusercontent.com/AOMediaCodec/roar/main/{LICENSE,PATENTS,Cargo.toml}`, `src/renderer/obr/{ambisonic_binaural_decoder.rs,ambisonic_rotator.rs}`, `src/renderer/obr/ambisonic_binaural_decoder/{sh_hrir_creator.rs,partitioned_fft_filter.rs,dsp_utils.rs}`
  - `tu-studio/IEMPluginSuite` (`GPL-3.0`): `https://raw.githubusercontent.com/tu-studio/IEMPluginSuite/master/BinauralDecoder/Source/{PluginProcessor.h,PluginProcessor.cpp}`
  - `thomasdeppisch/eMagLS` (`Chalmers Non-Commercial`): `https://raw.githubusercontent.com/thomasdeppisch/eMagLS/main/{LICENSE,lib/getMagLsFilters.m,lib/getEMagLsFilters.m,lib/getMagLsSphericalHeadFilter.m}`
  - `ebu/bear` (`Apache-2.0`): `https://raw.githubusercontent.com/ebu/bear/main/visr_bear/src/{top.cpp,dsp.cpp,panner.cpp,direct_diffuse_split.cpp,gain_calc_objects.cpp,gain_calc_hoa.cpp,sh_rotation.cpp,per_ear_delay.cpp}`
- **Slice 3（SDN / FDN / DVN / NUPOLS / Impulcifer）**：
  - `LIMUNIMI/Real-time-SDN` (`GPL-3.0`): `Source/SDN classes/{Room.h,Room.cpp,ScatteringNode.cpp,WaveGuide.cpp}`, `Source/Utils/DSPUtils.cpp`
  - `gdalsanto/diff-fdn-colorless` (`MIT`) & `gdalsanto/flamo` (`MIT`): `eq_design.py`, `model.py`, `losses.py`, `solver.py`, `README.md`
  - `Ion3rik/dark-velvet-noise-reverb` (`GPL-3.0`): `matlab/example_BrirModel.m`, `matlab/classes/DvnReverb.m`, `matlab/functions/{coher.m,estimateFilterProbabilities.m,assignFiltersGreedy.m,estimateJitter.m,velvetJitter.m}`
  - `neodsp/fft-convolver` (`v0.4.0`, `MIT`): `Cargo.toml`, `src/{lib.rs,two_stage.rs,utilities.rs}`
  - `jaakkopasanen/Impulcifer` (`MIT`): `hrir.py`, `impulcifer.py`, `impulse_response.py`
- **Slice 4（AutoEq / HpTF / Binaspect / 贝叶斯 / 头追）**：
  - `jaakkopasanen/AutoEq` (`MIT`): `autoeq/{constants.py,utils.py,frequency_response.py,peq.py}`, `targets/711 5128 delta.csv`
  - `pyfar/pyfar` (`MIT`): `pyfar/dsp/{regularization.py,dsp.py}`; `pyfar/sofar` (`MIT`): `README.md`; `DRC-FIR`: `https://drc-fir.sourceforge.net/doc/drc.html`
  - `QxLabIreland/Binaspect` (`Apache-2.0`): `binaspect.py`, `LICENSE`
  - `robaru/bayesian_listener` (`EUPL-1.2`): `bayesian_listener/{bayesian_listener.py,auditory_representation.py}`
  - `mpollow/CCTrack` (`MIT` code): `docs/protocol.md`, `firmware/lib/frame_codec/frame_codec.{h,cpp}`, `firmware/src/cdc_io.cpp`, `python/cctrack/_protocol.py`
  - `supperware/ht-api-juce` (`MIT`): `supperware/{LICENSE,Tracker.h,HeadMatrix.h}`, `README.md`, `https://supperware.net/bridgehead-notes/`
  - `opentrack/opentrack` (`ISC-like`): `OPENTRACK-LICENSING.txt`, `tracker-udp/ftnoir_tracker_udp.{h,cpp}`, `proto-udp/ftnoir_protocol_ftn.{h,cpp}`, `api/plugin-api.hpp`
  - `StarNumber12046/airpods-head-track` (No License): `Cargo.toml`, `README.md`, `src/{aacp.rs,head_tracking.rs}`

### 5.3 crates.io & Microsoft Learn / WinRT 官方 API 核验
- crates.io API 核验：`netcdf-reader` (`0.13.1`) / `hdf5-reader` (`0.13.1`), `rust-hdf5` (`0.8.7`), `hdf5-no-c` (`0.1.3`), `hdf5-pure` (`0.49.0-rc.1`), `sofar` (`0.4.2`), `rustyhdf5` / `rustyhdf5-netcdf4` (`1.93.0`), `hdf5` (`0.8.1`), `hdf5-metno` (`0.15.5`), `netcdf` (`0.12.1`), `hdf5-rust` (`2.0.0`), `sofars` (`0.6.3`)。
- Microsoft Learn / `MicrosoftDocs/winrt-api`（HTTP 200）：`ISpatialAudioClient`、`ISpatialAudioClient2`、`GetMaxDynamicObjectCount`、`GetNativeStaticObjectTypeMask`、`Audio Endpoint Properties`、`Windows.Media.Audio.SpatialAudioDeviceConfiguration`（`IsSpatialAudioSupported`, `ActiveSpatialAudioFormat`, `DefaultSpatialAudioFormat`, `ConfigurationChanged`）、`Windows.Media.Audio.SpatialAudioFormatSubtype`。

### 5.4 同行评审学术论文与标准（Crossref / arXiv API 核验）
- Spagnol, S., Tavazzi, E., & Avanzini, F. (2017). *Distance rendering and perception of nearby virtual sound sources with a near-field filter model*. Applied Acoustics 115:61–73. DOI: `10.1016/j.apacoust.2016.08.015`
- Arend, J. M., Pörschmann, C., Weinzierl, S., & Brinkmann, F. (2023). *Magnitude-Corrected and Time-Aligned Interpolation of Head-Related Transfer Functions*. IEEE/ACM TASLP 31:3783–3799. DOI: `10.1109/TASLP.2023.3313908`
- Lübeck, T., Arend, J. M., & Pörschmann, C. (2023). *Spatial Upsampling of Sparse Spherical Microphone Array Signals*. IEEE/ACM TASLP 31:1163–1174. DOI: `10.1109/TASLP.2023.3250841`
- Zaunschirm, M., Schörkhuber, C., & Höldrich, R. (2018). *Binaural rendering of Ambisonic signals by head-related impulse response time alignment and a diffuseness constraint*. JASA 143(6):3616–3627. DOI: `10.1121/1.5040489`
- Engel, I., Goodman, D. F. M., & Picinali, L. (2022). *Assessing HRTF preprocessing methods for Ambisonics rendering through perceptual models*. Acta Acustica 6:4. DOI: `10.1051/aacus/2021055`
- Ben-Hur, Z. et al. (2019). *Efficient Representation and Sparse Sampling of Head-Related Transfer Functions Using Phase-Correction Based on Ear Alignment*. IEEE/ACM TASLP 27(12):2249–2262. DOI: `10.1109/taslp.2019.2945479`
- Ben-Hur, Z., Brinkmann, F., Sheaffer, J., Weinzierl, S., & Rafaely, B. (2017). *Spectral equalization in binaural signals represented by order-truncated spherical harmonics*. JASA 141(6):4087–4096. DOI: `10.1121/1.4983652`
- Hold, C., Gamper, H., Pulkki, V., Raghuvanshi, N., & Tashev, I. J. (2019). *Improving Binaural Ambisonics Decoding by Spherical Harmonics Domain Tapering and Coloration Compensation*. ICASSP 2019:261–265. DOI: `10.1109/ICASSP.2019.8683751`
- Deppisch, T., Helmholz, H., & Ahrens, J. (2021). *End-to-End Magnitude Least Squares Binaural Rendering of Spherical Microphone Array Signals*. I3DA 2021:1–7. DOI: `10.1109/I3DA48870.2021.9610864`
- Berebi, D., Brinkmann, F., Weinzierl, S., & Rafaely, B. (2025). *Ambisonics Binaural Rendering via Masked Magnitude Least Squares*. ICASSP 2025:1–5. DOI: `10.1109/icassp49660.2025.10889034`
- Ivanic, J., & Ruedenberg, K. (1996 / 1998 erratum). *Rotation Matrices for Real Spherical Harmonics. Direct Determination by Recursion*. J. Phys. Chem. 100(15):6342–6347 (`10.1021/jp953350u`) & 102(45):9099–9100 (`10.1021/jp9833350`)
- Vilkamo, J., & Bäckström, T. (2017/2018). *Time–Frequency Processing: Methods and Tools*. Parametric Time–Frequency Domain Spatial Audio, Wiley, pp. 1–24. DOI: `10.1002/9781119252634.ch1`
- De Sena, E., Hacıhabiboğlu, H., Cvetković, Z., & Smith, J. O. (2015). *Efficient Synthesis of Room Acoustics via Scattering Delay Networks*. IEEE/ACM TASLP 23(9):1478–1492. DOI: `10.1109/TASLP.2015.2438547`
- Dal Santo, G., Prawda, K., Schlecht, S. J., & Välimäki, V. (2024). *Optimizing tiny colorless feedback delay networks*. `arXiv:2402.11216`; *FLAMO: An Open-Source Library for Frequency-Domain Differentiable Audio Processing*. `arXiv:2409.08723`
- Fagerström, J., Schlecht, S. J., & Välimäki, V. (2024). *Non-Exponential Reverberation Modeling Using Dark Velvet Noise*. JAES 72(6):370–382. DOI: `10.17743/jaes.2022.0138`, `arXiv:2403.20090`
- Majdak, P. et al. (2022). *Spatially Oriented Format for Acoustics 2.1: Introduction and Recent Advances*. JAES 70(7/8):565–584. DOI: `10.17743/jaes.2022.0026`
- Barry, D. et al. (2025). *Binaspect: Blind Analysis of Binaural Audio*. `arXiv:2510.25714`
- Barumerli, R. et al. (2023 / 2026). *A Bayesian model for human directional localization of broadband static sound sources* (`10.1051/aacus/2023006`) & *Acta Acustica* 10, 89 (`10.1051/aacus/2026084`, `arXiv:2606.24367`)
- 个性化选择经典文献（元数据/DOI 核验）：Iwaya (2006) `10.1250/ast.27.340`、Parseihian & Katz (2012) `10.1121/1.3671932`、Pelzer et al. (2020) `10.1121/10.0002884`、Zagala, Noisternig & Katz (2020) `10.1121/10.0001141`、Yamamoto & Igarashi (2017) `10.1145/3130800.3130838`

---

## 6. 未覆盖 / 存疑 / 待实机实测项

以下条目因客观限制（付费墙、上游 403/404、硬件依赖或尚未执行目标平台编译）**尚未取得一手完整正文或实机数值**，必须在 P1–P3 落地前逐项闭合：

1. **Windows 11 `ActiveSpatialAudioFormat` 关闭态实机返回值与 SDK 签名**：
   - `MicrosoftDocs/winrt-api` 未明确说明用户在系统设置中将空间音效切为「关闭」时 `ActiveSpatialAudioFormat` 返回空字符串 `""` 还是全零 GUID，且 `SpatialAudioFormatSubtype` 具体 GUID 字符串未直接刊印于文档（运行时可直读属性，但需在 Win11 实机上测试 Off / Windows Sonic / Dolby Atmos for Headphones / DTS Headphone:X 四态返回值与 `ConfigurationChanged` 触发时机）。
   - `ISpatialAudioClient::IsSpatialAudioStreamAvailable` 的 Learn 单页返回 HTTP 404，具体参数签名需从本地 Windows SDK `spatialaudioclient.h` 核对。
2. **`netcdf-reader 0.13.1` 在 `1.97.1-x86_64-pc-windows-gnullvm` 下的编译与真实 4D SOFA 兼容实测**：
   - 已核验其零 C 依赖与 MSRV `1.85`，但尚未在 Merula 离线 Cargo 缓存与 `gnullvm` 下实际编译，也尚未对真实 AES69-2022 `SingleRoomMIMOSRIR` `.sofa`（HUTUBS / FABIAN / ClubFritz 含压缩块与全局属性）运行端到端加载回归。
3. **Supperware Bridgehead `Profiles.txt` 默认内置 OSC 路径**：
   - `https://supperware.net/bridgehead-profiles-txt-file/` 返回 HTTP 404 且无 Wayback 快照；已核验硬件原生 USB-MIDI SysEx 与端口 `8000` / `/SceneRotator/quaternions` 示例，但默认 `Profiles.txt` 内置字符串待实机抓取 Bridgehead 安装包确认。
4. **受付费墙 / HTTP 403 / 无 DOI 限制未抓取正文 PDF 的学术论文**：
   - **Masiero & Fels (2011, AES 130th Paper 8388)** 的多佩戴上包络 $\mu + k\sigma$ 精确默认 $k$ 值；
   - **Gómez Bolaños, Mäkivirta & Pulkki (2016, JAES 64(10):752–761, `10.17743/jaes.2016.0030`)** 的未平滑 vs 1/2-oct 差值频变正则化精确系数公式；
   - **García (AES 2002, Paper 5660)** 与 **Fagerström et al. (DAFx24, Paper 63)** 正文公式与页码；
   - **Hold, Meyer-Kahlen & Pulkki (2023, Aaltodoc)** 与 **EBU Tech 3396**（HTTP 403；MagLS-PC 数值配方已通过作者 MIT 实现 `spaudiopy/decoder.py` 核验）；
   - **Vilkamo, Bäckström & Kuntz (2013, JAES 61(6):403–411)**（Crossref 404；算法已通过 `saf_cdf4sap.c` 与 Wiley 2017 `10.1002/9781119252634.ch1` 核验）及 **DAGA 2018 / DAGA 2021** DEGA 会议归档原文链接。
5. **`AOMediaCodec/roar` 专利许可法务评估与离线核溯源**：
   - 若未来考虑直接复用其资产而非纯净室重写，须经法务评估 `AOM Patent License 1.0` §1.2.1/§1.3 与 Merula `Apache-2.0` 的共存边界；此外其内置 1–4 阶 Rice 核原始离线生成脚本未开源，无法核实其具体算法（MagLS vs BiMagLS）。
6. **未逐行审计的次要仓库与闭源商业参考**：
   - `rustyhdf5 1.93.0`（README 404）、`chrisyeoward/ScatteringDelayNetwork`、`slundi/rt-fft-convolver`（未核实其尾部调度是否也存在突发尖峰）、`njh/drc-fir`（README 404，GPL 版本未抓）、`Goodhertz CanOpener`（闭源无公开极零点）与 Linkwitz/Meier 原始 RC 电路参数、`Binaspect` 中 `azimuth_map` 具体位置、`kcat/openal-soft/core/bs2b.cpp` 上游 `libbs2b` 原始发布许可（已选定净室 M/S 方案，不依赖该文件）、SADIE II / HUTUBS 跨库联合聚类的具体许可与网格差异。
7. **待实机硬件测量的生产性能与主观盲听指标**：
   - Windows 11 + 400 Hz USB-CDC IMU（CCTrack BNO085）+ WASAPI Exclusive `128f` / ASIO 实机端到端“运动到声音”延迟实测；
   - 160 动态对象 + 17 床声道在 P1/P2 落地后的真实火焰图与 L1/L2 缓存行剖面实测；
   - Phase 1 / 2 / 3 里程碑发布前的受控 `ITU-R BS.1116-3` 与 `MUSHRA`（`ITU-R BS.1534-3`）双盲主观听感评测。
