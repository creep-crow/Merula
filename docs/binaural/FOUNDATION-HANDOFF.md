# Merula 双耳引擎工程交接

[架构规格](./ARCHITECTURE.md)定义声学模型和 G1–G9，本文负责接口、文件和验收步骤。[验证记录](./VALIDATION.md)保存实测值和未覆盖项。[研究报告](./RESEARCH-REPORT.md)、[审计升级方案](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md)与[上游三分支全栈审计](./UPSTREAM-3BRANCH-AUDIT.md)分别记录初版设计、`2576ba1` 工作区审计及 `BestGreed/Native_Spatial_pipe`（`alpha-dev`/`OBR`/`codex/experimental-hoa-object-ingress`）的分期借鉴与避坑清单。旧设计中的示例签名、行号及“待新增”清单已由下面的源文件和接口约定取代。

## 1. 阶段与责任

### 1.1 产品范围

在 Windows x64 的 Croksor 播放链使用独立的 `Backend::Binaural`。渲染前保留原始对象、床、LFE、上混与断流语义，渲染后向 WASAPI 或 ASIO 输出双声道。参考 Crossfeed、混合空间和实测房间三模式共用此入口。完整实测房间和外设头追在 P2 验收，个性化与校准体验在 P3 验收。P0 保留可测的子集和明确的不可用状态。

### 1.2 阶段退出条件

按 P0 → P1 → P2 → P3 核验。表中每项均为目标。测试、实现、设备兼容性和听评需分别提供证据。T 标签标识可独立复现的基础契约，G 标签标识产品链路的定量门槛。一个测试名或单个覆盖率数字不能证明整项已达标。

| 阶段与出处 | 负责人和交付 | 通过所需证据 |
|---|---|---|
| P0 · 审计 §4.1 | Loop 4 汇总，Loop 1–3 分别复核场景、模式和双声道端点。纠正 ABI、17 床与 PCM、数值、实时栈、文件读取、配置事务和测试盲区。 | §3 跨层成功与失败用例，§4 T1–T9 基础部分，对称参考中矢面 ILD <0.01 dB，热栈 <16 KiB。`Test-Candidate.ps1 -Suite All` 全绿，Croksor ABI 原有 10 项及新增用例通过，`Lint-Windows.ps1` 零警告，`Verify-Candidate.py` 零问题。 |
| P1 · 审计 §4.2 | Loop 1 交付 3D/4D SOFA、8–192 kHz 文件转换、直达 A、共享 B、SH 旋转和相干交接，供 Loop 2、3 使用。 | G1–G4、G5 的 DFEQ 部分，真实 SADIE II/HUTUBS 与 4D SRIR，44.1/48/96 kHz 设备协商分层报告。A↔B 残余延迟 <0.05 sample。160 对象 + 17 床、48 kHz / 480 帧单核 <2.0 ms。 |
| P2 · [分段实施计划](#6-phase-2-分段实施计划) · 审计 §4.3 | Loop 2 交付完整三模式、SDN/Scattering-FDN/DVN、实测 BRIR、头追和重复空间化保护。 | G6–G8，NUPOLS 在各自实际期限内提交，P99.9 与均值之比作为诊断，运动到声音 <15 ms，Windows 11 四态矩阵，向 Loop 3 交付姿态、房间与电平证据。 |
| P3 · [分段实施计划](#7-phase-3-分段实施计划) · 审计 §4.4 | Loop 3 交付 5128 型号校准、可选个人 HpTF、自定义 SOFA 库与选耳、10 Hz Binaspect、Observatory 和双语配置。 | G5 耳机部分按来源分别验收、G7 回归、G9。选耳流程、DOM、Playwright、Python、EN/ZH、WCAG 2.2 AA、双声道输出与听评证据。 |

每一阶段都保留旧路径回归、依赖许可证和源清单。P1–P3 发布前另按[架构 §7.2](./ARCHITECTURE.md)提供 BS.1116-3 与 MUSHRA 受控盲听。仅有静默试验时，报告研发进度，并把缺测保留在对应发布条件中。

### 1.3 共同边界

- 兼容 `roar/olr`、`lira`、`lsac`、`dtsxHtCompact`、`wasapiUpmix`、既有 ASIO/AoIP 和 `notebookFilterFile` 配置。旧输入用历史输出或独立向量复核。禁止把双耳设置套到非双耳路径。
- 核心库保持 `#![forbid(unsafe_code)]`。渲染和输出写入回调不得申请或释放堆内存、等待锁、读写文件或网络、运行模型或触发 panic。预分配、资源烘焙和退休回收在非音频线程完成。大数组不能移到另一个热函数的栈上。
- 自动化用确定性输入、文件夹具、模拟外设和内存输出。不得播放到物理设备、改默认音频设备、驱动或系统服务。硬件与受控听评由独立实验记录。
- 遵守根目录 [AGENTS.md](../../AGENTS.md) 的 vendored 排除、`.patch` 字节保护和源清单规则。测试临时资产放到构建目录，勿提交录音、程序、调试符号或未经许可的数据。不得将低频空间信号合并为单声道。

### 1.4 Stitch 交接

专用工作区 `4d0ccbd6-7588-4d62-97b1-4ef01c1df141` 仅对应 `creep-crow/Merula`，分组 `9975666b-e744-4b7b-8526-f13bd836d3de`。七份 Context 对应本目录的七个文件。架构技能 `merula-binaural-architecture` 与四个专用技能分别服务四个 Loop。配置、关联和回读要求见 [Stitch 指南](./STITCH-LOOP-GUIDE.md)。

| Loop | 复核范围与交接内容 |
|---|---|
| 1 · `zpm0_WtiI6Y` | T1–T5、T6 空间部分和 G1–G5 空间部分。交出坐标定义、耳序、时延、离线矩阵和定位夹具。 |
| 2 · `HqZTNO6vfrA` | T6 晚尾、T8 模式、T9 姿态与 G6–G8。交出实测房间、姿态时钟、端点和时延记录。 |
| 3 · `RKawVBD_8hk` | T7、T8 输出、G5 校准、G7 和 G9。交出校准前后测点、用户授权、诊断与无障碍证据。 |
| 4 · `IVUmqCctgM0` | 汇总三个领域、下游实际接收、原有路径和发布条件。每阶段给出 `PASS`、`BLOCKED` 或 `NOT READY` 之一，附具体缺口和下一步。 |

交接报告记录 `phase`、`owner`、`changed_paths`、`handoffs`、`commands`、`expected`、`observed`、`blockers`、`next_gate`。标明提交与未提交改动、夹具来源及哈希、目标平台、测试和失败样例。审计 §4.5 的文件分工见 §2–3。§6 未取得的硬件、论文、许可证和数据结论见[研究报告 §7](./RESEARCH-REPORT.md)与[上游三分支审计 §6](./UPSTREAM-3BRANCH-AUDIT.md)。

### 1.5 上游三分支分期借鉴与避坑映射

下表将[上游三分支全栈审计](./UPSTREAM-3BRANCH-AUDIT.md)核验后的可借鉴资产与硬性护栏落入 Merula 现有 P0–P3 阶段；不局限双耳渲染，同步覆盖 PCM、配置安全、AoIP、ASIO、ROAR OLR、IAMF 与 AES67：

| 阶段 | 借鉴 / 改造项（来源分支） | 目标模块 | 主责 | 硬性注意事项（避坑护栏） |
|---|---|---|---|---|
| **P0 维护加固** | Win11 AppX 配对身份表（`alpha-dev` `ef34866`）；配置文档隔离 + 防重键/无损 `.number_string` + `.web.lock` `WriteLock`（`1fc2d36`/`5d167ea`/`902f9d3`）；`aoip_resident` 双锁交接 + `preS24Peak`/`first_error`/慢流取证（`hoa-object` `3ff0250`） | `pcm-capture`、`zig-scheduler`、`croksor/output/network.rs`、`visualization-frontend` | Loop 4 `IVUmqCctgM0` | **保留** `parseConfined()`、`module_guard`、v4 原子热重载与 `configFingerprint`；**暂缓 `38a027d` 硬编码 `-10 dB` AppX 衰减**（与 Merula 默认限幅器冲突）。 |
| **P1 核心定位与平台协同** | 8–192 kHz 预处理（FFT 与有界 sinc）、负/分数 `Data.Delay`、ARI<=1.1 兼容与 `Arc<Profile>`/UPOLA 骨架（`OBR`）；10-in-11 CI 留出法与 LFE 头转不变性；扬声器 OLR 升级 `ROAR 1.2.1` 7-Patch Opt5（`c9449e6`）+ `dda6464` PCM 切空间节拍重置 + ASIO `buffersReady`/8ms/`nsp_asio_service_wait`；以独立借用切片兼容既有 `SceneFrame`，预留 `libiamf` v2（LPCM/Opus/FLAC）解码和 `oar_reference/` 对拍（`hoa-object`）；`libiamf` bitstream ingress（P1 extension）标记为**独立延期轨道（非当前 P1/P2 退出阻塞）** | `binaural-renderer`、`croksor`、`audio-backends`、`zig-scheduler`、`tools/hoa-adm/` | Loop 1 `zpm0_WtiI6Y`（空间）+ Loop 4 `IVUmqCctgM0`（平台/OLR） | **修复上游 `ListenerUp` 球坐标 Bug**；用 **Tikhonov (`cond<100`) + BiMagLS + SVD CovConst** 替代未正则 Cholesky 与标量群延迟；**绝不合入 `roar-1.2.1-obr.patch`**；**必须消除 `iamf.rs`/`lfe_band.rs` 实时线程 `Vec`/`Cow` 堆分配**，排除 `fdk-aac` 与 `experimental-opus-flac.patch`。 |
| **P2 外化、追踪与开放网络** | OpenTrack 环回 48 B UDP Producer（`OBR` `obr/tracking.rs`）；`measure_scene_loudness.py` BS.1770-5 7.1.4 独立校验（`hoa-object`）；WASAPI 排空/设备失效离线夹具（`OBR`）；Apache-2.0 `modules/aes67/` 开放网络输出（`alpha-dev`）（P2 extension，标记为**独立延期轨道（非当前 P1/P2 退出阻塞）**） | `binaural-renderer/pose.rs`、`audio-backends/tests/`、`zig-scheduler`、新增 `modules/aes67/` | Loop 2 `HqZTNO6vfrA`（外化/追踪）+ Loop 4 `IVUmqCctgM0`（AES67） | **禁用上游 10 ms 超时暴力甩回与 ROAR 1.0° 死区**；同时补齐**双方均缺失的 Win11 双重空间化检测**；**严禁原样上线 `aes67` 2 点线性 `clock_servo.rs`**，必须替换为 Merula AVX2 96-tap Kaiser-sinc 多相 ASRC（覆盖 1/4 ms）、暴露 `pinnedGm` + `module_guard` 并优化混合自旋降核耗。 |
| **P3 体验、配置与遥测** | `OutputDrafts` 跨输出草稿隔离与 JSON 冲突确认（`alpha-dev` `363116d`/`6b51c7b`）；`validate-binaural` 离线诊断 CLI（参考 `validate-tears`）；泛化 0–4OA `hoaInput`/`iamfIngress`/`lastBlockFrames` 可视化契约（`hoa-object`） | `visualization-frontend`、`zig-scheduler/main.zig`、`contracts/visualization/v0/schema.json`、`telemetry` | Loop 3 `RKawVBD_8hk` | 与现有 `rendererDrafts`、EN/ZH 100% 键对齐及 WCAG 2.2 AA 保持一致。 |

## 2. 双耳核心库

### 2.1 文件与边界

以 [Cargo.toml](../../modules/binaural-renderer/Cargo.toml)、[Rust 入口](../../modules/binaural-renderer/src/lib.rs)和源码为接口依据。模块表中的 P1–P3 条目是各自的交付责任，新增辅助模块应随交接一起登记。

| `modules/binaural-renderer/` | 责任与检查点 |
|---|---|
| `src/scene.rs`、`src/pose.rs` | P0 床枚举、方向与位置、6DoF 换轴、姿态校验和有界原子快照。P1 SH 旋转与四元数插值。P2 归零、追踪时钟和预测。 |
| `src/profile_file.rs`、`profile-windows/`、`src/sofa.rs`、`src/sofa/` | P0 本地文件边界。P1 的 `container` 读约定与轴，`geometry` 核对坐标和耳序，`resample` 转换采样率和额外延迟。3D HRIR 与 4D MIMO SRIR 分别返回 `Profile` 和 `RoomProfile`。 |
| `src/mesh.rs`、`src/dtf.rs`、`src/upsample.rs` | 球面 Delaunay 与 Voronoi、最小相位分解、总时差与传播时差、稀疏方向的刚球预均衡和 ERB 校正。保留原实测行与外推信息。 |
| `src/assets.rs`、`src/calibration.rs`、`src/mixer.rs` | 控制线程创建解码器、准备内置 H7 与解析参考的缓存，估算 K 加权粉噪标定增益。模式时序、房间起点与 LFE 增益独立。不得按路径缓存个人 SOFA。 |
| `src/hrtf.rs`、`src/direct_path.rs`、`src/dvf.rs` | P0 修复中线偏移。P1 头径缩放、三阶 Thiran、128 抽头最小相位交错核、安全向量化和一阶 Spagnol DVF。 |
| `src/solver.rs`、`src/correction.rs`、`src/shared_correction.rs` | MagLS-PC、BiMagLS、Hermitian 谱分解实现的 CovConst。分别核对单总线的中侧补偿和双总线的分耳补偿、头径插值、低仰角反例与 2–4 kHz 功率。 |
| `src/hoa_bus.rs`、`src/rotation.rs`、`src/hoa_fir.rs` | 16/25 路 ACN/SN3D 声场，Ivanic–Ruedenberg 旋转、对称 M/S、非对称双核和共享分区卷积。辅助通道在头部坐标中计算，不得再次旋转。 |
| `src/routing.rs`、`src/glide.rs`、`src/glide/`、`src/lib.rs` | 槽号、代次、Top-K 驻留和双向 60 ms 交接。`design.rs` 在准备期生成时间、相位和低频投影表，`winding.rs` 解析相邻谱线间的相位周数，`guard.rs` 用只读相邻原型和低频约束处理交越处的消减，`terminal.rs` 和 `settle.rs` 识别插值方向的相位反转并约束两端窄谷，`crossover.rs` 处理两路在低频肩部同时变弱的特例。检查 64→0→64 连续重设时仍能填满空缺，并在头转、反向和静音交替时检查叠加。确认两端为零、拆块、途中换向、静音与尾音。 |
| `src/hoa_input.rs`、`src/scene.rs` | 在控制线程调用 `prepare_hoa_input`，稳定的混合模式用 `process_block_with_hoa` 接收已解码的 `HoaSceneSlice`。每个声场由借用的 ACN/SN3D 平面组成。拒绝超过解码阶数、超出 `MAX_HOA_INPUT_PLANES`、长度错误与非有限输入。空数组经原接口排空尾部。 |
| `src/crossfeed.rs`、`src/room.rs`、`src/room/`、`src/lib.rs` | 互补 M/S、模式状态、LFE 与静态标定。六墙早反射和保留方向的 FOA 发送分别进入镜像路径与八线四级散射 FDN、双耳 DVN。`room/alignment.rs` 负责在控制线程拟合实测房间。 |
| `src/brir_profile.rs`、`src/brir.rs`、`src/nupols.rs`、`src/transfer.rs` | 房间文件准备、声源重投影、分摊卷积和未变化活动路径的状态移交。保留独立四通道 WAV 矩阵路径。 |
| `src/hptf.rs`、`src/metrics.rs` | P0 逆滤波与计量工具的独立测试。P2 完整模式和房间计量。P3 连接耳机校准输出，分析线程生成 Binaspect 诊断。 |
| `tests/phase0_contracts.rs` 及补充测试 | 固定刺激和独立参考，记录哪些是合成夹具、真实测量和负例。将 P1 的定位和目标机耗时与基础契约分开。 |

### 2.2 关键类型与时序

**场景入口。** `SceneFrame` 携带 `seq`、`frames`、`discontinuity` 和借用的 `ObjectSlice`、`BedSlice`、可选 `lfe`。音频为平面 `f32`，每路长度恰为本块帧数。对象由 `slot_id` 和 `generation` 标识，原始 `raw_xyz_m` 为 Windows 右/上/后 `[f64;3]`。对已加权 PCM 使用 `gain=1`。重复槽、重复床、重复 LFE、非法长度、非有限值与超过坐标上限的有限值必须在写入历史前拒绝。

**床与 PCM。** 下表的 Windows 编号按 SDK 10.0.26100.0 `um/SpatialAudioClient.h` 的 `AudioObjectType` 核对。WAVEFORMATEXTENSIBLE 的扬声器掩码、入口包标签和内部枚举是三个命名空间。

| 来源 | 映射与约束 |
|---|---|
| Windows `7.1.4` | 位 1–12，按顺序为前左、前右、中置、LFE、侧左、侧右、后左、后右、顶前左、顶前右、顶后左、顶后右。`LowFrequency=16`。 |
| Windows `8.1.4.4` | 附加 `8192/16384` 为 `BottomFrontLeft/Right`，`32768/65536` 为 `BottomBackLeft/Right`，`131072` 为 `BackCenter`。共 17 个静态位置，含独立 LFE。 |
| Windows 立体声 | `262144/524288` 即 `StereoLeft/Right`，分别汇入前左/右。未知静态位消费其包并跳过，不使工作线程退出。 |
| 仅 PCM 使用的位置 | 前中左、前中右、顶中、顶前中、顶后中使用 Merula 标签，与 Windows 底部声道分开。`BedChannel::ALL` 可容纳 17 + 5 个不同位置。14–16 路 PCM 的后中置另映射到 `131072`。 |

**姿态。** `HeadPose.quat_xyzw` 用右/前/上单位四元数，单位姿态为 `[0,0,0,1]`。位移 `pos_xyz_m` 亦用右/前/上米制坐标。对象转换为该坐标后减去位移，再逆旋转。床只逆旋转。`timestamp_ns` 用 QPC 纳秒，0 代表无时间戳。`flags` 的位 0/1/2 分别表示跟踪、位置有效、回中。`AtomicHeadPoseSlot` 使用原子载荷的快照，竞争时有界重试并保持最近完整姿态。P2 再验收 400 Hz 外设、回中与预测。

**配置。** `BinauralConfig` 与 Zig `Settings` 的基准块为 48 kHz / 480 帧。核心支持 1–4096 帧固定块。Croksor 在追踪会话中将每个输入包分为四个 120 帧视图。默认 `bimagls`、近场开启、三阶、直达上限 16、半径 87.5 mm。解码器类型、设备格式和头追来源变更需要重启。半径、阶数、近场和 K 可以随联合更新进入同一版本。头追会话中大跨度 K 调整每包分批迁移最多两个在用名额。验证目标值和实际计数都能收敛。

**兼容性。** Windows x64 的双耳 C 结构 v1、v2、v3、v4 依次为 88、96、104、112 字节。先读尺寸和版本再解引用相应布局。v3 追加标志位和以微秒计的预测基准，v4 追加可选房间衰减上限和保留字段。联合重载的外层 v4 与内部 DSP v3 维持原布局。详见 [Croksor ABI](../../modules/croksor/README.md#binaural-controls)。

**时钟。** 资源导入、场景与设备分开计量。ASIO 和 WASAPI 独占按 44.1、48、96 kHz 协商。WASAPI 共享把旧配置的 48 kHz 映射为 v3 接口的请求值 0，跟随 Windows 立体声混音。指定 44.1 或 96 kHz 时须与混音格式一致。重开前清除旧时钟，分段累计有效设备帧与时长。零漂移下 480 个源帧分别对应 441、480、960 个设备帧。EQ、卷积、前瞻和录音仍使用 48 kHz 源帧。观测台的 `rendererDelayFrames` 和 `resamplerLookaheadSourceFrames` 按 48 kHz 换算，`deviceBufferFrames` 按实际设备采样率换算。渲染延迟和重采样预读取零帧时有效。设备缓冲报告为零帧时按未知处理，缺测用 `null`。这些字段不能直接推断硬件往返时延。

| 参数 | 约定 |
|---|---|
| `mode`、`equalLoudnessMatch` | `crossfeed/hybrid/brir` 对应 0/1/2。默认 `hybrid`。匹配使用预先标定的固定偏移。模式切换用 20 ms 等功率淡化。 |
| `headRadiusMm`、`maxDirectObjects`、`hoaOrder` | 70–110 mm，默认 87.5，换算到 Rust 的米。K 为 0–64，默认 16。HOA 阶数 3 或 4。K=0 要能独立验证 Path B。 |
| `externalization`、`rt60MidS`、`roomDimsM`、`drrFrontProtectDb` | 0–1、0.1–0.8 秒、三维各 2.5–12 m 且总容积 30–250 m³、0–24 dB。房间发送量以世界系方向计算。 |
| `lfeGainDb`、`decayTrimS` | 增益 −24 至 +10 dB，默认 0 dB。模式 1 固定单位旁路。房间衰减上限对应 Rust 的 `decay_trim_s`，有限且非负，留空保留原衰减。旧四通道 WAV 不接受裁剪。 |
| `crossfeed` | 兼容角度 15–45°、馈送 −12 至 0 dB、截止 400–1500 Hz、延迟 0–400 µs。P2 优选工作区间与极值保护见架构 §3.4。 |

**状态与测点。** `BinauralEngine::process_block` 写入等长 L/R，`reset` 清除历史，`tail_frames` 覆盖尾部，`metrics` 发布已处理的块。定时入口 `process_block_timed` 记录实际使用的姿态。Croksor 累积 480 帧节目功率和互相关，再计算 ILD、IC。无有效房间拒绝模式 3。旧四通道矩阵走 `with_room`，方向房间走 `with_brir`。后者保留 16 个方向床和虚拟扬声器重投影，LFE 始终独立回加。

### 2.3 依赖、许可证与资源

- 根据 `Cargo.toml`、`Cargo.lock` 和构建目标核对实际依赖，包括传递特征和 Windows 专用库。控制线程解析使用 `netcdf-reader 0.13.1` 加纯 Rust HDF5 后端。44.1/96 kHz 重采样使用 `rubato 5.1.1`，48 kHz 直接保留，其余支持的速率使用有界 sinc 表。FFT 为 `rustfft` / `realfft`。要求目标工具链可离线编译，不依赖系统 C HDF5。旧 `sofar 0.4.2` 能力有限。替代方案须在验证记录注明覆盖差距和原因。
- Apache-2.0、MIT、ISC 等代码移植逐文件保留版权、许可证及适用的 NOTICE。上游 `BestGreed/NativeSpatialPipe` 的 `modules/tears-adapter/`、`modules/aes67/`（零外部 crate，`ModerRAS` PR #1）、配置安全栈、`ef34866`、`dda6464`、`aoip_resident` 锁与离线工具均为 Apache-2.0，净室适配时按 Apache-2.0 §4 保留署名与变更记录。SAF 只考虑许可明确的 ISC 核心。禁止把 GPL、LGPL、EUPL、非商用、无许可代码或其受限核资产引入双耳库或 Apache-2.0 核心（包括 `modules/media-foundation/iamf/`、`modules/inferno-windows/` 的 GPL 边界，非自由 `fdk-aac`，以及 IEM、SPARTA、SAM、BinauralSH、SAF tracker/hades、FFTW、3DTI、OpenAL Soft、Real-time-SDN、DVN、Mesh2HRTF、bayesian_listener、eMagLS、无授权 AirPods 实现等）。按论文独立实现算法，现有隔离后端的规则不变。
- `aom-roar` 仅允许在扬声器 OLR 路径升级至 `v1.2.1` + 前 7 份 Opt5 补丁（保留 `BSD-3-Clause-Clear` + `AOM Patent License 1.0` 声明）；`roar-1.2.1-obr.patch` 禁止合入耳机路径，`aom-roar` OBR 仅作离线比较。不得把其 Rice 核当已知算法真值或未经审查直接打包。另行评估 AOM 专利条款和生成来源。
- SADIE II v2-2 H7 依据[原文件与许可记录](../../modules/binaural-renderer/data/NOTICE-SADIE.md)选择并固定。已核对镜像、文件哈希和内嵌许可，未取得 Zenodo 全包逐项比对。旧镜像的非商业条款不得按新版许可覆盖。HUTUBS 为可选、须署名的扩展。保留来源、版本、主体 ID、原始与派生资产哈希、授权和修改记录。KEMAR 可作对照。不要默认捆绑 ARI、FABIAN、许可冲突的 SONICOM、KU100 镜像或没有许可依据的联合聚类、测具与耳机曲线。用户自有文件导入不能自动取得再分发权。完整冲突清单见[研究报告 §5、§7](./RESEARCH-REPORT.md)。

## 3. 跨层集成与故障验证

### 3.1 Croksor、PCM 与 C ABI

| 文件 | 交付责任与反例 |
|---|---|
| `modules/pcm-capture/pcm_ingress.cpp`、`first_party_player_identity.h`、`modules/zig-scheduler/pcm_capture.zig` | P0 以能力位决定是否在包内保留额外 PCM 位置；逐列激励 14–16 路，验证旧 7.1.4 折叠与旧桥兼容；**P0 维护同步补齐 `first_party_player_identity.h` Win11 `F531DD3F...`/`B850EA82...` AppX 配对表（保持默认 0 dB，不硬编码 `-10 dB`）**。 |
| `modules/croksor/src/input/scene_ingest.rs`、`unified_input.rs`、`src/packet.rs` | P0 同时检查统一输入、compact、断流租约、代次、上混床和 NSPO，覆盖 17 路原生床、PCM 额外位置和立体声别名。P1 合入 `dda6464` PCM 切空间接管节拍重置（`SpatialCadence` + `reset_pcm_cadence`）与 `ROAR 1.2.1` 7-Patch Opt5（仅 OLR）。`tests/decoded_elements.rs` 用相同 PCM 平面验证两后端。`t9_full_elections_preserve_packets_without_heap_activity` 与 `t9_repeated_primary_changes_reuse_all_lane_storage` 分别验证满队列和连续换主，工作线程正常退出时须把入口存储交还控制线程。`libiamf` v2 元素解码器和 DLL 传输仍是后续接口。 |
| `src/render/backend.rs`、`src/render/binaural.rs`、`src/output/output_pool.rs`、`src/output/output_pool/network.rs` | P0 交接 `DecodedBlock` → `SceneFrame` → 平面 L/R 与 NSPT → 交错 `Block`，双耳拒绝 AoIP 输出/路由；**P0 维护在 `network.rs` 补齐 `preS24Peak`/`clippedSamples`/`first_error` 与慢流遥测**。P1 按实测延迟报告 `rendererDelayFrames`。 |
| `src/dsp/output_processing.rs`、`src/dsp/convolution.rs` | P0 双声道 EQ、向量化实数 FFT 错相 UPOLS 卷积（`2954822`）、延迟和限幅。实测房间与校准不能重复卷积。P2 单独准备 BRIR 能量归一化和多级 NUPOLS。P3 独立部署左右耳 HpTF，验证 65,536 taps 上限与头尾交接。 |
| `abi-exports.json`、`Check-AbiExports.py`、`test_abi_exports.py`、`README.md` | P0 核对 Rust 源码、清单、文档、生成 DLL 与 Zig 的符号及布局。确认旧导出仍在、已移除导出未恢复、未声明的 `nsp_*` 会失败。 |

**导出核对。** 当前 [Croksor 导出清单](../../modules/croksor/abi-exports.json)包括 48 个核心符号及 13 个 `aoip-output` 符号。P2 通过版本化的配置和能力位扩展既有双耳调用。用生成 DLL 的完整导出表核对，再验证以下行为。

| 符号 | 调用契约 |
|---|---|
| `nsp_pipeline_binaural_capabilities` | 位 0–2 为扩展床和 PCM、联合重载、P1 渲染器和 v2 配置。位 3–6 为定时追踪、方向 BRIR、文件热切换、衰减裁剪。符号缺失按无能力处理，忽略未知位。 |
| `nsp_pipeline_create_binaural_live` | 创建双声道管线，校验配置版本、尺寸、布局、路径和已准备房间。失败返回空句柄。 |
| `nsp_pipeline_set_head_pose` | 校验坐标和四元数，竞争失败保留原姿态。P2 接通外设输入后分测传输、QPC 时间、刷新和回中。 |
| `nsp_pipeline_update_binaural_config` | v1/v2 更新标量，文件指针为空。v3/v4 标志 2 替换整组文件。无效文件、过期准备、非法配置及非双耳管线拒绝更新。联合更新走下节的准备接口。 |
| `nsp_pipeline_binaural_metrics` | 成功返回最近有效块的 `direct/overflow/beds/fading/age_us/ild_db/ic/mode`。尚无有效块或快照读取失败时返回错误，不把缺测写成有效的零读数。 |

创建和三个控制/查询操作在 C 边界用 `catch_unwind` 隔离可展开错误。校验空指针和参数后再读结构，调用方保证外部内存合法、句柄存活，销毁与控制调用串行。Rust 单测覆盖有效管线、错误、失败后恢复与输出一致性，Python 的导出数检查仅证明符号层。

### 3.2 Zig 调度、Schema、WebHost 与设备

以下路径相对 `modules/zig-scheduler/`。`contracts/output-layouts.json` 的 `deviceLayouts` 定义 `2.0`，原有扬声器布局与其分开。

1. **P0 配置、布局与文档安全。** `playback.schema.json`、`desktop_playback.zig`、`binaural.zig` 和 `native.zig` 共同限定 `renderer=binaural` 与 LSAC 互斥。核对 fixed/unified、上混、物理通道映射与出界索引。`outputProcessing.trim/delayFrames/mute/invert` 对双声道按 L/R 长度校验，同时保留旧 WASAPI+LSAC 双声道校准。扬声器阵列按各自布局验证。ASIO 不允许依赖设备硬件音量的 `loudness`。**P0 维护引入 `config_document.zig` 与 `config_file.zig`（休眠段隔离投影、全层级重键拒绝、`.number_string`/`raw` 无损精度、共享 `.web.lock` `WriteLock` 与 `RevisionConflict`）及 `aoip_resident.zig` `startup.lock`/`resident.lock`/`reuseOrRetire` 交接锁，保留 `parseConfined()` 与 `module_guard`。** P1 的资源和输出采样率分开校验，CLI、Schema 和前端应一致；立体声 ASIO 补齐 `buffersReady`、`>48 kHz` 8 ms 队列下限与 `nsp_asio_service_wait`。
2. **P0 事务。** `host.zig` 的 `applyLiveDspReload` 和 `native.zig` 先确认全部目标管线、能力和参数。普通 DSP 使用 v3。联合重载用 v4 `NativeOutputReloadConfig` 封装 v3 DSP 与双耳配置，通过 `nsp_pipeline_prepare_output_reload` 连同可选卷积快照准备。任何准备失败均 `discard` 已准备的资源，全部就绪才 `commit`。测试空管线、旧 DLL、最后一路失败、无效滤波器和失败后的再次成功。核对 `dsp-reload-status.json`、修订号、读回参数与输出。控制侧失败原子性和不同回调在同一采样点切换是两件事，分别记录测量范围。
3. **P0 状态。** `host.zig`、`wasapi_control.zig`、`pcm_capture.zig` 和输出 JSON 应区分 `rendererLayout` 与 `deviceLayout`。ASIO 双耳的 `outputLayout` 为 `2.0`，`outputChannels` 为 2，双耳录制使用 `binaural-stereo.f32`。核对 `outputBackend`、`adapter=Binaural`、指标、延迟和文件名。保留旧 ROAR 路径。
4. **P0 错误归因。** `web_host.zig`、`backend.zig` 与 `i18n-messages.js` 对齐 `InvalidBinauralConfig`、`BinauralBrirRequired`、`BinauralConflictsWithLsac`、`BinauralRequiresStereo48000`、`ExternalTrackerUnavailable` 以及新增的采样率或声道错误。双耳校准定位到 `outputProcessing.*`，非法资源定位到 `binaural.sofaFile` 或 `binaural.brirFile`。旧设备错误只在对应路径显示。拒绝未接通的跟踪器，不发送伪姿态。
5. **P0 文件。** 先按用途检查扩展名（HRTF 为 `.sofa`，基础矩阵为 `.wav`），拒绝 UNC、设备路径、相对路径、ADS、符号链接和联接点绕行。Rust 直接 ABI 入口也要执行检查。Windows 在读取同一文件句柄前用 `GetFinalPathNameByHandleW` 复核本地终路径和类型。对 128 MiB 边界、读中增长、截断和解压后超限维度做负例。P2 启用 4D BRIR 后再按约定和维度放行房间 SOFA。
6. **P2 设备。** `modules/audio-backends/src/wasapi_pool.cpp`、`wasapi_control.zig` 与 `web_host.zig` 共同验证实际端点格式、事件、动态对象数与告警。测试 Off、Sonic、Atmos、DTS 以及切换设备。CCTrack、Supperware、OpenTrack 用可重复线协议夹具先测，真实设备的时延另列。协议细节见[架构 §4.3](./ARCHITECTURE.md)。

### 3.3 Telemetry 和前端

- **P0**。`modules/telemetry/service.py` 与 `modules/visualization-frontend/app.js` 用 `outputBackend === 'wasapi'` 区分设备。ASIO 双耳不得因设备为 `2.0` 而显示等待 WASAPI。核对模式、L/R、指标缺失/过期和非双耳回归。`configuration-model.js`、`configuration.js` 和 `i18n-messages.js` 统一互斥、路径错误、双声道 EQ/卷积及实时或重启分类。
- **P1**。配置页的采样率选择与实际适配能力联动。验证 SOFA 文件错误、头径单位、K、阶数、路由和采样率的往返读写，禁止显示运行时不支持的成功状态。
- **P2**。表明真实房间准备情况、设备风险和姿态时钟，文件切换失败继续显示当前资源。外设降级时报告原因。
- **P3**。把完整 10 Hz 指标、`ITD_hist`、`ILR_hist`、`ITD_spect_diff` 与 `directPose` 传到 `listener-follow.js` 和 WebGL2 Observatory。覆盖 −35 dBFS 门限两侧、静音、左右反转、延迟和掉线。验证房间尺寸、前方保护、头追、响度、路径、预设、校准、采样率、`OutputDrafts` 跨输出草稿隔离、`validate-binaural` 诊断 CLI、泛化 0–4OA `hoaInput`/`iamfIngress` 遥测和 6–8 轮选耳流程。要求 `test-i18n.js`、`test-contrast.js`、`test-configuration-page.js`、Python 服务和端到端 DOM/Playwright 证据，核对 EN/ZH 占位符及 WCAG 2.2 AA。

### 3.4 构建与 CI

`tools/ci/Prepare-Windows.ps1` 准备锁定依赖，`.github/workflows/windows-build.yml` 的缓存键覆盖相关锁文件。`tools/ci/Lint-Windows.ps1` 负责 Rust 格式、全目标离线 Clippy、Zig 与 PowerShell。Croksor 和原生接收器构建后将运行时 DLL 与 Cargo 缓存的硬链接分离，保留加载端的单链接约束。`tools/Build-Product.ps1` 通过 Croksor 构建双耳库并验证 DLL。`tools/ci/Test-Candidate.ps1` 的 `Binaural` 和 `Core` 分别检查核心库和相关集成。Python 导出检查应另行运行，Linux 的 `tools/ci` 单测不能替代 Windows 全套测试。

## 4. T1–T9 静默离线契约

从 [phase0_contracts.rs](../../modules/binaural-renderer/tests/phase0_contracts.rs) 及 Croksor 集成测试开始。按领域另附 SOFA、采样率、DSP、Zig、WebHost 和前端用例。对照须来自独立计算、物理不变量、直接卷积或已知信号。**禁止复制被测公式的常数得出同一结果，或只检查初始化的零缓冲。** 下表区分 P0 的基础反例与后续 G 项，真实路径尚未接通时保留缺测。

| 标签 | P0 刺激与可判定的结果 | 后续验收 |
|---|---|---|
| T1 坐标和姿态 | 六轴及斜向、负高度、0–4 阶实球谐、Yaw/Pitch/Roll 和组合旋转。向前平移超过 1 m，近场对象可过头，床保持原方向。测试无效四元数、竞争和时间戳。角度或归一化往返误差 <1e−6。 | P1 G1 用独立实球谐参考和分阶矩阵复核 SH 旋转。 |
| T2 脉冲与路由 | 对 160 对象和 17 床错开 ±0.5 脉冲，覆盖块末、下一块、声部消失和尾部，加入 PCM 位置和未知静态位。用独立 FIR 或分路叠加对照，检查声道、时序、极性及断流。 | P1 G2 加上真实 HOA 各列与直接 FIR，残差 <−110 dB、无额外整样点偏移，LFE 串扰严格为零。 |
| T3 低频双耳线索 | 正前、正后、正顶、两侧和非零仰角分别测延迟与 ILD。对称参考中矢面 ILD <0.01 dB，侧向低频相位不能塌陷。构造已知分数起点和 `Data.Delay`，检查耳序与延迟只计一次。 | P1 G3 按架构各频点和粉噪分别测 A、真实 B、交接，31.5–1500 Hz 最大 ITD 误差 <20 µs。 |
| T4 LFE | 三模式单独及叠加已知活动场景，启用非零 LFE 增益并旋转姿态，做有/无 LFE 差分。左右同幅，模式 1 单位增益，切换增益无阶跃，方向和尾音支路没有 LFE。 | G2 复测方向总线，P2 G7 分开记录独立 LFE 和最终双声道。 |
| T5 运动 | 扫过方位接缝、中矢面和高仰角，含快速头转、跨块和换路。按已知信号的物理斜率和静止对照测块内外残差、THD 与高频陷波。不得用固定峰值百分比掩盖点击。 | P1 G4 用真实 SOFA、升降级和双向 A↔B，逐耳 1 ERB 频带额外衰减 <1.5 dB，共同延迟差 <0.05 sample。 |
| T6 漫射场与尾音 | 等面积方向扫描并按功率平均，检查实测通路中的公共谱峰能否移除，保留带内外谱和左右差异。尾音记录脉冲响应、衰减、低频与高频差异。 | P1 G5 在 2–4 kHz 取 13 个 1 ERB 频带，扩散场总功率偏差 ≤1.5 dB。P2 G6 的理想无头场相对 sinc 目标在 500 Hz–8 kHz 的有符号相干 RMS 偏差 <0.15。有头与实房使用匹配参考。平滑参考夹具跨接缝的短时带能量偏差 <0.5 dB，故障对照须检出漏块和重复。 |
| T7 HpTF | 用带窄谷的合成耳机曲线，向实际滤波器写入延后单位脉冲，读取真实输出全部采样。区分输入时刻前、主峰前及主峰后，检查 1 kHz 通带、窄谷和高频过渡。 | P3 G5 的 5128 路径检查参考变换及独立同型号测量，L1 检查五次摘戴轮流留一。两者均要求起点前泄漏相对输入峰值 ≤−120 dB，主峰前能量占比与时长另报。验证最小相位、已实现的传递函数与余量。设计提升 ≤+6 dB，复测 ≤+6.05 dB，1 kHz 数字锚点绝对误差 <0.2 dB。 |
| T8 模式与真峰 | 粉噪、突发后停顿和有实际尾长的房间夹具，切换并反向重选。核对 20 ms 等功率权重、稳态非激活模式调用次数、无 AGC 压尾及回跳。Crossfeed 同测单声道和差声道，覆盖极值、极性和梳状峰。 | P2 G7 用完整三模式与下游限幅器，集成响度差 ≤0.5 LU，真峰值 ≤−1.0 dBTP。重建率至少 192 kHz，源与设备重采样后分别检查。P3 校准后重测。 |
| T9 实时与恢复 | 预热后至少 200 块，含满载、姿态、资源、重置和配置变更。线程局部计数要求零分配、零释放。错误长度、恶意坐标 `[1e308,0,0]`、NaN/Inf、非法配置、重复槽和 LFE 都要拒绝并验证随后合法块。重置后与新实例同输入比较。 | P0 另测整条热调用链栈 <16 KiB。P2 G8 扩至至少 1,000 块及锁等待检查。 |

**额外证据。** SOFA 需要合法、截断、异常维度、错误约定、度/弧度、耳序翻转、非零听者位置、分数时延和多采样率夹具。对 3D `Data.Delay` 分开测试标准 `IR/MR` 与兼容扩展 `I×1/M×1`。对 4D 分别测试 `MRNE` 和 `MREN`，包括 N 与 E 等长的反例，按命名轴检验 `IRI/MRI/MRE` 和 `IRE/MRE`。真实压缩文件要记录许可、约定、维度、数据摘要及解析结果。4D 合成文件和真实 MIMO SRIR 分别报告。

**复核优先级。** 按[架构 §7.3](./ARCHITECTURE.md)区分实现错误、感知相关工程预算和诊断。极窄单音异常要保存频率、时长与绝对电平。若频带、独立场景和稳定音对照都无退化，停止追逐该单点。对宽带增益、反复点击、声像偏移、实测超期或可信听感反馈仍要复查。未做的听评和设备测试不能写成通过。

**性能证据。** 在 release 构建中给出目标机、CPU、负载、预热、均值、分位数、最大值与超时块。展示火焰图和缓存计数时注明采样方法。暂时无法获取的证据不要填零。

## 5. 复现与清单

### 5.1 Windows 准备与快速核对

在仓库根目录运行。新克隆先按 [AGENTS.md](../../AGENTS.md) 安装固定工具及钩子，用 `./tools/ci/Prepare-Windows.ps1 -Stage All` 准备 Rust `1.97.1-x86_64-pc-windows-gnullvm`、Zig `0.13.0`、LLVM 和离线依赖。已有工具链按脚本要求配置环境。下面各命令分别检查退出码，保留首个失败原因。

```powershell
$python = python -c "import sys; print(sys.executable)"
python modules/croksor/Check-AbiExports.py
python -m unittest discover -s modules/croksor -p 'test_*.py' -v
python -m unittest discover -s modules/telemetry -p 'test_*.py' -v
./tools/ci/Test-Candidate.ps1 -Python $python -Suite Binaural
Push-Location modules/visualization-frontend
try { & npm.cmd run test:offline } finally { Pop-Location }
```

### 5.2 全量检查

```powershell
./tools/ci/Lint-Windows.ps1
./tools/Build-Product.ps1 -Python $python -MediaFoundation -PcmCapture -BrowserIdentity -Wasapi -SkipCroksorTests
./modules/freesurround/Build.ps1 -TargetDirectory build/freesurround-mature480 -Window 480 -HalfHop
./tools/ci/Test-Candidate.ps1 -Python $python -Suite All -ReuseBuiltScheduler
ruff check tools modules
ruff format --check tools modules
python -m unittest discover -s tools/ci -p 'test_*.py' -v
node --test modules/browser-identity/atomic-file.test.mjs
python tools/Check-MarkdownEncoding.py .
pre-commit run --all-files
python tools/ci/Verify-Candidate.py
```

另按 [AGENTS.md](../../AGENTS.md) 对受管的第一方 JS/MJS 运行 Biome 和 `node --check`。Windows CI 和 Linux 快速检查的范围不同，分别记录。构建与测试输出仅放 `build/`，不得把生成物加入源清单。

提交前核对 `git ls-files`。除 `docs/core-source-manifest.json` 自身外，所有受管文件都须登记。新增文件使用 `origin=public-maintained` 和清单当前的 `publicBaseRevision`，变更文件按 `raw.replace(b'\r\n', b'\n')` 计算 SHA-256，删除文件时同步删除记录。不要用无关文件的新哈希覆盖尚未审查的改动。钩子若修改文件，重新检查差异和清单。最终要求 `problems` 为空且进程退出码为 0。

### 5.3 P1 定量测量

以下程序都使用内存数据，不启动真实设备。使用相同的工具链和目标目录，保留命令、提交、退出码、完整标准输出和失败样本。安装目录以外的用户自有文件只在本地提供。

```powershell
$tc = '+1.97.1-x86_64-pc-windows-gnullvm'
$target = 'x86_64-pc-windows-gnullvm'
$crate = 'modules/binaural-renderer'
$out = 'build/ci-test/binaural-measurements'
$common = @('--locked', '--offline', '--target', $target, '--manifest-path', "$crate/Cargo.toml", '--target-dir', $out)
cargo $tc build @common --examples --release
$exe = "$out/$target/release/examples"
foreach ($order in 3,4) {
    foreach ($decoder in 'bimagls','magls-pc') {
        $opt = @('--order', $order)
        if ($decoder -eq 'magls-pc') { $opt += '--magls-pc' }
        & "$exe/measure_motion.exe" @opt --suite all --dense
        & "$exe/measure_motion.exe" @opt --suite g3-all
        & "$exe/measure_motion.exe" @opt --suite lf-grid --dense
        & "$exe/measure_motion.exe" @opt --suite handoff-risk --dense --raw > "$out/risk-$decoder-$order.log"
        & "$exe/measure_motion.exe" @opt --suite handoff-grid --dense > "$out/grid-$decoder-$order.log"
        & "$exe/measure_motion.exe" @opt --suite handoff-grid --five-hz > "$out/fine-$decoder-$order.log"
        & "$exe/measure_motion.exe" @opt --suite handoff-grid --five-hz --interpolated > "$out/interpolated-$decoder-$order.log"
        & "$exe/measure_spatial.exe" @opt --blocks 2000 --direct 16 --trace-csv "$out/$decoder-$order.csv"
    }
}
```

`handoff-risk` 保留原单音诊断网格。`handoff-grid --dense` 取全部 2,818 个 H7 顶点及 82 个运动位置，2–16 kHz 每 25 Hz 共 561 个频点。`--five-hz` 覆盖同样的方向和区间，每个方向 2,801 个频点。四种配置共 129,966,400 项频率、方向、耳侧和路由组合。另加 `--interpolated` 时改查 832 个独立位置，同样按 5 Hz 间隔覆盖 37,286,912 项。按双向、双耳、1 ms 滑窗检查。用稳态和时变两种筛查结果的并集选取风险频率，再通过公开渲染接口以实信号复测。额外衰减以较弱端点为基准，上冲以较强端点为基准。每个方向都计入筛查，不能按耳电平删除样本。

G4 以[架构 §7.1](./ARCHITECTURE.md)的听觉带宽为准。完整运动用 25 Hz 间隔实测，完整交接网格分别用 25 Hz 和 5 Hz 间隔计算。中心从 2 至 16 kHz，按 ERB-rate 等分取 38 个。频带边缘按实际交叠积分，动静两侧在同一频带上累加功率后再比较。每次标准交接有 3,840 帧及 3,793 个连续窗口。每一路的 `ERB_loss_dB` 必须严格小于 1.5。持续保留 `DIAG` 单音异常及频带上冲，核对所有双向重放。运动与交接的快速 CI 子集还包括四个代表性频带、固定风险角度和中心单音达到 1 dB 的附加频带。

**稳态差异。** 将头半径设为 87.5 mm，执行 `& "$exe/measure_motion.exe" --suite endpoints --order 3 --raw`。四阶用 `--order 4`，单总线追加 `--magls-pc`。可选 `--sofa` 绝对路径及 `--radius-mm`。每个实测方向分别以 960 帧脉冲响应求直达和共享两路音色。按 25 Hz 步长、每个频格实际覆盖的对数宽度给线性功率加权。计算 100–16,000 Hz 全带和以 100、1,500、2,000、4,000、8,000、16,000 Hz 为边界的五段。ILD 为左耳电平减右耳电平。按原始测量网格的球面积比较方向分布，不能让极区的密集采样放大问题。用 `--raw` 可复算每个统计值。大范围恶化时，先分清稳态滤波器和换路包络的责任。

**单点复核。** 开发中遇到窄谷，先用下面的命令重放一个方位角、仰角和中心频率。随后的 `DIAG` 行区分静态 A/B、双向切换、单音与 1 ERB、左耳与右耳及同步双耳功率和。按 1、10、20 ms 滑窗显示两端电平、下陷和上冲。超线时间以满足条件的滑窗起点数除以 48 得到毫秒数，可含多段。左右相加前保留同一时刻，功率和不能代替每耳结果或感知响度。该命令只作排查，不能单独判定阶段通过。

```powershell
& "$exe/measure_motion.exe" --suite handoff-probe --order 4 --magls-pc --point 107.3778452536578 -71.9474299959206 5220.5
& "$exe/measure_motion.exe" --suite handoff-probe --order 4 --magls-pc --point 110.5234299358948 -73.5513102362536 5870
```

**完整复测。** 渲染算法、参考文件或验收测法改变后，在候选版本集中执行一次[声学测量工具](../../tools/ci/Measure-BinauralAcoustics.py)。在同一工作树内构建以上三个示例，设置 `MERULA_TEST_HUTUBS_SOFA` 为本地 HUTUBS pp2 原始 HRIR 文件的绝对路径。工具分组执行 33 项测量，包括上述 G3/G4、H7 和 pp2 的低频网格，以及 G5 的三个头模。对二进制和文件计算摘要，逐项保存原始日志、退出码与覆盖数，复算重放及频带峰值，检查双向重放计数、频带宽度、滑窗与全部频点数量。输入发生变化、测量失败或覆盖不完整时返回非零。用新目录保存每轮结果。计时验收应在声学任务退出后另跑。

```powershell
python tools/ci/Measure-BinauralAcoustics.py --examples $exe --hutubs $env:MERULA_TEST_HUTUBS_SOFA --output "$out/acoustics" --jobs 4
if ($LASTEXITCODE) { throw "Incomplete acoustic measurements" }
```

**复核已有证据。** 仅修改报告或交接文字时，在同一工作树保留原始二进制、两份耳模和整轮输出。用以下命令按当前验收逻辑重读原始记录，检查输入摘要、用例列表、实参、返回码、日志摘要及每项覆盖数。它不写入文件，也不会重新渲染。缺失或失败的测量不能据此补成通过。复核只能证明原测量对应的二进制，无法判断新源码是否已重建。

```powershell
python tools/ci/Measure-BinauralAcoustics.py --examples $exe --hutubs $env:MERULA_TEST_HUTUBS_SOFA --output "$out/acoustics" --verify-only
if ($LASTEXITCODE) { throw "Cannot verify saved acoustic evidence" }
```

每轮选新的 `--trace-csv` 路径。性能测量只给基准进程设置单核亲和性。分别追加 `--static --fixed-head`、`--static`、`--fixed-head` 或不追加参数，区分静态、仅转头、仅动源与同时运动。前 256 块预热，记录 2 ms 和 10 ms 超时次数及迁移数。CPU 周期、墙钟、硬件缓存计数和听感有不同的含义。

在 Windows 上用[计时工具](../../tools/ci/Measure-BinauralTiming.py)一次运行 16 组。`--cpu` 由机器拓扑决定。以下示例固定逻辑处理器 2。工具为每次执行创建新目录，保留可执行文件摘要、全部原始样本、每组日志和 `summary.csv`。逐组校验时间列、时间表、摘要及实际读取的姿态时间戳。任何一块渲染耗时达到 2 ms，或节拍模式下迟到加渲染耗时达到 10 ms，工具在写完报告后返回非零结果。两者单独计数，不能相加当作掉块数。不要移除抢占期间的观测值。

```powershell
python tools/ci/Measure-BinauralTiming.py --exe "$exe/measure_spatial.exe" --cpu 2 --output "$out/continuous"
python tools/ci/Measure-BinauralTiming.py --exe "$exe/measure_spatial.exe" --cpu 2 --paced --mmcss --output "$out/paced"
```

连续压力与真实节拍两轮均保留 160 个动态对象和 17 个床。单核 2 ms 预算按有节拍的 480 帧回调逐块验收，连续模式照样计数和返回超限，分别报告。固定 K=16 时，每组竞争者的两次换路至少间隔 1,920 帧（40 ms），只有两段淡化的首尾重叠。同时检查 127 帧和 480 帧的分块、候选重新排名、退场补位和显式改 K。第二轮以固定 10 ms 时间表运行，给当前测试线程申请与播放宿主相同的 MMCSS `Pro Audio` 普通优先级。结束后退出该类别。单独记录迟到时间和超过整周期的次数。基准不打开设备，不启动服务，不修改系统调度策略。

如需分辨调度与处理开销，用同一程序和参数仅保留 `--paced`，另存到新的输出目录。这组普通线程对照不代表产品调度。对达到周期末的每一块，统计开始时已超期、渲染不到 2 ms 却超期的数量以及连续超期区间。统计可以重叠。检查会话结束报告中 `rendererScheduling` 和 `outputHandoffScheduling` 的 `requested`、`registered`、`prioritySet`、`reverted`。直接调用 DLL 时须确认宿主设置。

`--suite lf-grid --dense --sofa <绝对路径> --radius-mm 87.5` 可复测个人耳模。外部回归用环境变量 `MERULA_TEST_SADIE_DIR`、`MERULA_TEST_HUTUBS_SOFA`、`MERULA_TEST_SRIR_SOFA` 和 `MERULA_G5_HUTUBS_SOFA` 提供受试者目录、自由场、房间及 G5 参照文件。指定这些路径后运行 `cargo $tc test @common --no-fail-fast -- --include-ignored --nocapture`。没有这些输入时只报告实际执行的内置用例。

## 6. Phase 2 分段实施计划

每个勾选项对应一段可单独复测的实现。勾选表示有该项的工程验证记录。真机验收单列在 P2.8c，发布听评另列。测点、版本和缺项见[验证记录](./VALIDATION.md#p2-动态房间与追踪)，整期判定遵循[架构 §7–8](./ARCHITECTURE.md)。

P2 从 `87359df` 的 P1 直达声 A、共享声场 B 和四维房间文件读取出发。[渲染入口](../../modules/binaural-renderer/src/lib.rs)将对象和床分别送入六墙反射与一阶声场，方向 BRIR 接收未预混的场景。跟踪会话在包内更新四次姿态。

| 小阶段 | 前置 | 阶段完成条件 |
|---|---|---|
| [P2.1 参考监听与基线](#p21-参考监听与基线) | P1 | 能以同一组输入复现 Crossfeed、干声和 LFE 输出 |
| [P2.2 六墙早反射](#p22-六墙早反射) | P2.1 | 能逐墙核对到达时间、方向、增益和转头响应 |
| [P2.3 晚期混响](#p23-晚期混响与-g6) | P2.2 | 混合模式的完整房间通过 G6 |
| [P2.4 实测房间离线渲染](#p24-实测房间离线渲染) | P2.1 | 多通道 BRIR 有独立的逐样本参考输出 |
| [P2.5 实时卷积与热切换](#p25-实时卷积与热切换) | P2.4 | 长尾按时输出，换文件失败仍使用原房间 |
| [P2.6 头部追踪](#p26-头部追踪) | P2.1 | 可从外设数据包追到渲染实际采用的姿态 |
| [P2.7 Windows 11 端点保护](#p27-windows-11-端点保护) | P2.1 | 模拟设备能复现告警、解除、失效和排空 |
| [P2.8 整体验收](#p28-整体验收与交接) | P2.3、P2.5、P2.6、P2.7 | G7、G8、真机时延及端点矩阵达标，发布听评单列 |

**分段复测。** 下列命令在仓库根目录运行。P2.1–P2.3 可只测合成房间。P2.4 可用合成矩阵，设置 `MERULA_TEST_SRIR_SOFA` 指向本机 WDR `BRIR_CR1_KU_MICS_L.sofa` 的绝对路径时会追加实测响应及产品 DLL 对照。P2.6、P2.8 的跨层测试使用已构建的产品 DLL。§1.5 的 AES67 输出和 IAMF 输入另行跟踪。

```powershell
./tools/ci/Test-Phase2.ps1 -PlanOnly
./tools/ci/Test-Phase2.ps1 -Stage P2.1,P2.2,P2.3
./tools/ci/Test-Phase2.ps1 -Stage P2.4,P2.5
./tools/ci/Test-Phase2.ps1 -Stage P2.6,P2.7
./tools/ci/Test-Phase2.ps1 -Stage P2.8
```

在空闲目标机上另跑 `./tools/ci/Test-Phase2.ps1 -Stage P2.5,P2.8 -Timing -Cpu 2`。逻辑处理器 2 是示例，按本机拓扑选择。长卷积用 MMCSS 和固定节拍。运动场景与 K 调整测试另在指定处理器上逐包计时，保留即时调整对照。默认在 `build/ci-logs/phase2/` 下生成新目录。摘要中的 `focused` 代表所选检查，`phase2` 仍需真机记录。退出码 0、1、2 分别表示所选检查通过、有失败、缺少前提或证据。

另用[内存输出长测](../../tools/ci/Measure-Phase2Pipeline.py)检查发布 DLL 的入队、渲染、换房间、输出回调及排空。每次指定新目录。普通单输入包的 160 个声源名额分配给 143 个动态对象和 17 个床声道，完整的 160 个动态对象加 17 个床由 G8 多输入压力测试覆盖。合成姿态目标间隔为 2.5 ms。DLL 上报最近完成块的姿态年龄，逐片消费另见 `phase2_profiles` 的 `P2_POSE` 记录。

```powershell
python tools/ci/Measure-Phase2Pipeline.py --output build/ci-logs/phase2-pipeline --strict-period
```

`--strict-period` 将预热后每包从预定提交时刻到 Python 收到回调的 10 ms 期限计入退出码。省略该选项仍记录超期，退出码只反映功能和证据是否完整。调度迟到和 Python 回调开销会影响结果。原生队列与渲染统计包含预热包，物理运动到声音时延仍需单独测量。

### P2.1 参考监听与基线

- [x] **P2.1a 固定对照输入。** 在 [phase2_reference.rs](../../modules/binaural-renderer/tests/phase2_reference.rs) 中复用原有基线，固定单声道、反相、逐床脉冲、移动对象和独立 LFE。记录 48 kHz / 480 帧下的时间原点、左右增益与尾长。关闭房间后能复现 P1 的 A/B 输出，LFE 仅在末端等幅加入一次。
- [x] **P2.1b 验证模式 1。** 对照 [crossfeed.rs](../../modules/binaural-renderer/src/crossfeed.rs) 已有的互补 M/S，扫测 500–700 Hz、150–300 µs 及 §2.2 的兼容极值。扣除共同延迟后，和声道对照单位增益、零相差，差声道检查极性、峰值和调参连续性。故意施加错增益、反相和错一帧，确认测试均能检出。只对复现出的偏差修改滤波器。

### P2.2 六墙早反射

- [x] **P2.2a 先验证一面墙。** 在 `BinauralEngine::route` 合并发送前保留床身份、对象坐标、代次和增益。沿用世界坐标的前方保护，排除 LFE。用偏心单声源与镜像源独立计算路径长度、相对直达声的延迟、入射方向和距离衰减。转头应改变双耳响应，房间发送增益保持不变。
- [x] **P2.2b 扩展至六墙。** 在 [room.rs](../../modules/binaural-renderer/src/room.rs) 接入六墙一阶 SDN。控制线程准备墙面吸收系数，渲染线程平滑更新并执行 Thiran 分数延迟。逐墙单独激发再叠加，检查平移、旋转、房间尺寸变化、重置和尾音排空。直达谱平滑带宽不超过 1 ERB，关闭 Path C 后重跑 P2.1a。

### P2.3 晚期混响与 G6

- [x] **P2.3a 单测晚尾。** 实现 8–16 线、四级散射 FDN 和每秒 1,500 脉冲的双耳 DVN。固定随机种子，核对正负抖动、唯一 Nyquist 点、分带衰减曲线及双耳去相关。理想无头各向同性场在 500 Hz–8 kHz 的有符号 IC(f) 相对 sinc 参考的 RMS 偏差须 <0.15。
- [x] **P2.3b 接上早反射。** 用房间尺寸、实测早反射包络与 RT60 校准混合时间，在运行中的两段响应之间等功率交接。平滑夹具跨接缝的 10 ms 滑窗分带能量相对连续参考偏差须 <0.5 dB。插入漏块和重复块都要能检出。有头场用同耳模参考，实房用原 BRIR 同段晚尾。

### P2.4 实测房间离线渲染

- [x] **P2.4a 准备响应。** 复用 [RoomProfile](../../modules/binaural-renderer/src/sofa.rs) 读取 `SingleRoomMIMOSRIR`，补入 Impulcifer 多通道浮点 WAV。保留朝向、发射器与耳序，`Data.Delay` 只应用一次。所有通道共用最早可信起点。用弱直达后接强反射的夹具验证首达、耳间差与反射间隔。按 Lundeby 噪底估计只缩短衰减，整套矩阵共用归一化增益。
- [x] **P2.4b 建立卷积参考。** 在 `SceneFrame` 的 17 个床位置中，直接映射 16 个方向声道，LFE 独立旁路。把对象重投影到虚拟扬声器。用每路延迟、左右增益各异的短响应做时域直接卷积，验证前后、上下、耳序和叠加。保留旧四通道 WAV 矩阵回归，缺房间时明确拒绝启用模式 3。

### P2.5 实时卷积与热切换

- [x] **P2.5a 先对齐采样。** 在双耳核心实现 64 / 512 / 4096 帧 NUPOLS，经 [Croksor 双耳后端](../../modules/croksor/src/render/binaural.rs) 接入多通道输入。对照 P2.4b 逐耳检查分区边界、跨块脉冲、重置及最后一个有效样本。普通输出卷积器保留原有保护，避免二次卷积。
- [x] **P2.5b 再核对期限。** 把尾部分区的 FFT、乘加及逆变换分摊到多个头块。用稀疏长响应核对所有分区的采样位置，再用密集长尾施压。480 帧回调至少覆盖 61,440 帧的全部 128 个相位，再做多轮长测。每个分区按输出所需时刻交付，无欠载、漏样或重样。记录最慢块和队列余量，P99.9/均值超过 1.3 时排查原因。
- [x] **P2.5c 最后接入换文件。** [后台任务](../../modules/zig-scheduler/profile_worker.zig)准备 SOFA/BRIR，[渲染端](../../modules/croksor/src/render/profile_exchange.rs)按整组接收。保留未改变的活动路径。换入新响应时先等最晚一列首达，再用 20 ms 等功率淡化。冷房间可取消，旧资源在非音频线程回收。注入坏文件、连续改选、准备乱序和回收队列满，核对失败后实际声音、状态文件和读回值仍对应原版本。

### P2.6 头部追踪

- [x] **P2.6a 用合成姿态打通时钟。** 复用 [AtomicHeadPoseSlot](../../modules/binaural-renderer/src/pose.rs) 和 `nsp_pipeline_set_head_pose`。统一 QPC 纳秒时钟，测试回中、乱序、竞争与断流。480 帧内按 4 × 120 帧刷新并做 SLERP，记录每段实际消费的时间戳。小于 1° 的连续转动仍有效，预测上限 15 ms，超时平滑回归。保持 P1 的非整分块与 A/B 交接回归。
- [x] **P2.6b 先接 OpenTrack。** 在 [Zig 配置](../../modules/zig-scheduler/binaural.zig) 中仅开放已接通的来源。独立 I/O 线程只监听 `127.0.0.1:4242`，严格校验 48 字节小端帧，换算厘米、角度和轴向。回放坏包、积压、重连，核对最新有效姿态、拒收计数和过期状态。
- [x] **P2.6c 接入硬件协议。** 分别回放 CCTrack USB-CDC 和 Supperware MIDI/OSC。按[架构 §4.3](./ARCHITECTURE.md)验证校验和、串口启动陈旧帧、时间戳回绕与实际 OSC 配置。保存 400 Hz 输入、FFI 发布及渲染取样轨迹。物理时延留到 P2.8c 实测。

### P2.7 Windows 11 端点保护

- [x] **P2.7a 判定当前端点。** 在 [WASAPI 后端](../../modules/audio-backends/src/wasapi_pool.cpp) 按端点 ID 读取 `ActiveSpatialAudioFormat`，订阅变化并用动态对象数交叉核对。模拟 Sonic、Atmos、DTS 开启时应分别识别对应格式。关闭、未知、不可用三种结果分别上报。切换端点后忽略旧设备的迟到事件。
- [x] **P2.7b 接通告警与恢复。** 经 `wasapi_control.zig` 和 `web_host.zig` 向 Web Portal、托盘同步风险与恢复状态，提供显式独占模式操作，保存并重启后生效。用模拟 WASAPI 和 ASIO 驱动验证排空、设备失效、迟到回调静音和重开。自动化不修改系统音频设置。

### P2.8 整体验收与交接

- [x] **P2.8a 三模式电平 G7。** 在 [mixer.rs](../../modules/binaural-renderer/src/mixer.rs) 更新完整房间的静态增益标定。用相同节目、门控和尾长做 BS.1770-5 独立复核，三模式集成响度两两相差 ≤0.5 LU。覆盖 20 ms 切换、反向重选和停顿留尾。独立 LFE 不计入模式标定，回加后测限幅与设备重采样输出。重建率至少 192 kHz，最终立体声真峰值 ≤−1.0 dBTP。
- [x] **P2.8b 实时压力 G8。** 在产品路径组合 160 个对象、17 个床、转头、切换模式、换文件和退场。预热后至少 1,000 块，实时路径零堆分配、零释放、零阻塞等待，热栈 <16 KiB。另做长测，报告调度迟到、实际期限、最坏块和掉块。复跑 G1–G6 相关场景和 §5.2 全量检查。
- [ ] **P2.8c 真机验证。** 单独记录 Windows 11 四态与换设备结果，三种开启态全部告警，关闭态零误报。用 400 Hz USB-CDC IMU 分测 WASAPI 独占 128 帧和 ASIO，每个目标后端至少完成 20 次目标试次且共同采集采样率 ≥1000 Hz，物理运动到声音均须 <15 ms。对齐触发与输出时钟，保留分布和异常。只缺硬件证据或有效目标试次不足时标为 `NOT READY`，已有硬性反例时标为 `BLOCKED`。

**真机复核。** 可单独运行[端点只读检查](../../tools/endpoint-probe/Read-SpatialEndpoints.ps1)。在同一目标设备逐态记录 Windows 界面、WinRT 活动格式、动态对象数、页面和托盘告警，核对换设备后旧告警已清除。时延实验用同一采集时钟同步记录物理转动触发和实际耳机输出的首次可辨响应，分别报告设备、缓冲、方向、阈值、原始样本数、分位数、最大值和超期数。不能从姿态年龄推算声学时延，也不能扣掉预测值。

[时延复核工具](../../tools/ci/Check-Phase2Motion.py)只计算已有的同步录音标记。运行 `python tools/ci/Check-Phase2Motion.py --template` 获取 CSV 表头。每次试验一行，`backend` 填 `wasapi-exclusive` 或 `asio`。`capture_hz` 是测量录音采样率（目标试次须 ≥1000 Hz；非目标配置行按诊断保留），`motion_frame` 与 `response_frame` 为同一录音中的帧号。未检出时保留该行并将相应帧号留空。运行 `python tools/ci/Check-Phase2Motion.py markers.csv --output report.json` 生成新报告。任一目标试次达到 15 ms 即越线，缺后端、缺标记或任一目标后端已完成目标试次不足 20 次不会通过（未检出留空行不计入 20 次门槛）。原始录音、标记选择、共同时间基准和设备设置需另行复核。

每次交接按 §5.2 更新源清单并核验。Loop 2 向 Loop 3 交付房间响应、姿态轨迹、设备矩阵和电平报告，Loop 4 复核阶段结论。发布前按[架构 §7.2](./ARCHITECTURE.md)另行记录经授权的受控听评。

## 7. Phase 3 分段实施计划

先让用户在没有测量麦克风的情况下，选好耳机型号、导入自己的 SOFA 库、比较耳模并撤销改动。**最短路径为 P3.0 → P3.1 → P3.3，再与 P3.4 汇合。** 建库可在 P3.0 后独立推进。P3.2 保留给有个人测量的用户。P2.8c 与发布听评继续单列，整期结论遵循[架构 §7–8](./ARCHITECTURE.md)。

| 小阶段 | 前置 | 可单独验收的结果 |
|---|---|---|
| P3.0 数据契约 | P1 文件读取与 P2 软件交接 | 区分耳机校正、选耳数据和房间文件，旧配置行为不变 |
| P3.1 型号校准 | P3.0 | 一套 5128 数据生成可复核的校正 FIR，无需用户实测 |
| P3.2 个人校准 | P3.0，复用 P3.1 的滤波器设计 | 五次佩戴留一报告，用户可选 |
| P3.3 双声道输出 | P3.1，L1 就绪后追加回归 | 切换校正、旁路、失败回滚和 G5/G7 产品链证据 |
| P3.4 自定义库与选耳 | P3.0，联调时接 P3.3 | 能直接指定文件、筛选跨库候选、盲选并恢复原设置 |
| P3.5 Binaspect | P3.0 | 从有标记的双耳测点到 10 Hz 快照可追溯 |
| P3.6 配置与诊断 | P3.0，按 P3.1–P3.5 的交付逐项接入 | 跨输出草稿隔离，离线预检与运行时判定一致 |
| P3.7 Observatory | P3.3–P3.6 | 双语配置、真实姿态、可访问性与浏览器回归 |
| P3.8 验收与交接 | 各交付路径及前序证据 | 按校准来源、选耳效果、设备和受控听评分项判定 |

### P3.0 数据契约

- [ ] **P3.0a 分开保存。** 在 [播放配置](../../modules/zig-scheduler/playback.schema.json)及 `desktop_playback.zig` 区分输出设备上的耳机校正与混合模式的方向耳模。保留 `binaural.sofaFile` 直选和 H7 默认值。旧配置缺校准字段时旁路。换耳模、换耳机、换房间分别只改对应资源。
- [ ] **P3.0b 固定复测输入。** 准备平坦、宽峰、窄谷、整体增益偏移和已减 DF 的频响，以及方向稀疏、耳序反转、有分数延迟的 SOFA。固定采样率、测量参考与摘要。自动化全程静默，合成与实测分别报告。

### P3.1 免个人测量的 5128 校准

- [ ] **P3.1a 先做导入预览。** 读取 5128 耳机原始 FR、正向 5128 DF 和同参考 5128 SOFA。展示型号、耳垫或耳套、工作模式、频率单位、来源、测量侧、补偿状态和共同有效频段。区分 AutoEq/REW 原始数据、误差与逆 EQ。缺 1 kHz、单位不明、混入 711 或重复补偿时给出具体原因，预览不改当前输出。
- [ ] **P3.1b 校对参考。** 按[架构 §4.2.1](./ARCHITECTURE.md#421-用-5128-数据代替用户实测)，在 [SOFA 原始响应](../../modules/binaural-renderer/src/sofa.rs)进入 [DTF 分解](../../modules/binaural-renderer/src/dtf.rs)前取得公共响应。导出 DF 与 SOFA 的差值、约束前后的校正量及预测残差。对照相同 FR 与 DF 得到 0 dB、宽峰 +4 dB 得到 −4 dB、整体偏移不改结果。核对只提供两份数据的降级路径。用非均匀方向网格检出误用等权或 dB 平均。
- [ ] **P3.1c 生成并独立复核。** 扩展 [hptf.rs](../../modules/binaural-renderer/src/hptf.rs) 的控制线程设计。按 L0 做 6–8 kHz 平滑过渡、8–11.5 kHz 陷波保护、双向斜率 ≤18 dB/oct、提升 ≤+6 dB 和 ≥8 倍零填充最小相位设计。截窗后按 T7 复测。用原始 5128 方向响应核对重建，再以未参与拟合的同型号测量对比校准前后的分带误差。分别报告拟合与独立误差，缺独立数据时保留缺测。

### P3.2 可选个人 HpTF

- [ ] **P3.2a 拟合与留一。** 左右耳各五次摘戴，按架构 §4.2.2 对齐、计算上包络和频变正则。每次用四组拟合、一组留出，记录参数、漏封、每耳偏差与最差频带。五份相同的型号曲线不能充当五次佩戴。
- [ ] **P3.2b 切换来源。** 个人档案与型号校准互斥，取消或导入失败保留原版本。五次留一只验收 L1，普通用户可直接从 P3.1 进入 P3.3。

### P3.3 双声道输出

- [ ] **P3.3a 接通一对滤波器。** 在 [Processor](../../modules/croksor/src/dsp/output_processing.rs) 复用 [UPOLS](../../modules/croksor/src/dsp/convolution.rs)。在控制线程明确用户已有 FIR 与校正的合并或冲突处理，禁止静默覆盖、重复应用或绕开每声道 65,536 taps 上限。对照独立时域卷积，测分区接缝、最后一帧、旁路、热切与回滚。切换方向耳模后校正系数摘要不变。
- [ ] **P3.3b 产品回归。** 用 48 kHz 引擎分别验证 WASAPI 与 ASIO 的 44.1/48/96 kHz 设备路径。执行 T7/G5、三模式 G7 和实时 G8 回归，记录校正后响度、限幅与设备重采样后真峰。已补偿的 BRIR 不得重复校正。模拟驱动与实机证据分列。

### P3.4 自定义 SOFA 库与选耳

- [ ] **P3.4a 先交付导入与直选。** 在 [配置页](../../modules/visualization-frontend/configuration.js) 支持多选、目录和可选清单。后台逐文件用 [profile_file.rs](../../modules/binaural-renderer/src/profile_file.rs) 与 P1 读取器校验。混合目录包含中文路径、好文件、重复内容、损坏文件、越界链接、房间及 5128 参考，逐项给出可用角色或拒绝原因。可取消、重扫、移除库，保留源文件。选中项缺失或内容变化时提示重新确认，失败不丢当前耳模。
- [ ] **P3.4b 再做跨库候选。** 按[架构 §4.1](./ARCHITECTURE.md#41-p3--约两分钟的-hrtf-选择)建立本地索引。跨库去重、按受试者分组，记录测量覆盖和特征有效性。检查重复导入、文件改名与扫描顺序不改变候选，相同路径替换内容会使对应缓存失效。验证水平环、缺失仰角和不同采样率。无可比候选时保留直选，只有一个可用文件时跳过聚类。
- [ ] **P3.4c 最后接入盲选。** 建议用 3–5 轮做自适应定位、1 轮比较外化感和音色、2 轮在保留方向上与原耳模换序复核。用带固定种子的模拟回答复测一致、矛盾、平局、退出和加载失败。保存候选摘要、设置、题序与分项结果到本地，遥测不带路径或受试者身份。真人用时、推荐收益和定位改善另测。

### P3.5–P3.8 诊断、界面与验收

- [ ] **P3.5 分析与遥测。** 从 [metrics.rs](../../modules/binaural-renderer/src/metrics.rs) 经有界队列向分析线程送样，标明测点和校准状态。按架构 §4.2.2 验证 4096/1024 STFT、−35 dBFS 门限、反转、静音和丢帧。经 [可视化契约](../../contracts/visualization/v0/schema.json) 与 [Python 服务](../../modules/telemetry/service.py) 传递 10 Hz 直方图、有效率、真实姿态和过期状态。
- [ ] **P3.6 配置安全与离线诊断。** 保留 `rendererDrafts`，用 `OutputDrafts` 隔离设备、采样率和耳机校正。验证 JSON 重键、精度、版本冲突及撤销。在 [调度器](../../modules/zig-scheduler/main.zig) 新增 `validate-binaural`，无需启动播放即可预检校准参考、库成员和输出兼容性。按 §3 接通 0–4 阶输入遥测。
- [ ] **P3.7 Observatory 与可访问性。** 接入 `directPose` 和声场诊断，覆盖房间、头追、响度、路径、校准与选耳。验证 EN/ZH 键及占位符、键盘、错误定位、WCAG 2.2 AA、离线 DOM 与 Playwright 端到端流程。
- [ ] **P3.8 工程验收与听评。** 按 §5.2 复测，向[验证记录](./VALIDATION.md)提交 G5、G7 和 G9。选耳用未参与选择的新方向，与原耳模或 H7 配对比较，保留固定 OBR 对照。报告方位与仰角误差、前后反转、有效覆盖、误报、外化和音色。预先约定统计方法与实际有意义的差值。离线模拟、目标设备和经授权的受控听评分开归档。
