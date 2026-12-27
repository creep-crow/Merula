# 上游 `BestGreed/Native_Spatial_pipe` 三分支全栈调研与 Merula 分期借鉴报告

> - **调研基准时间**：2026-12-27
> - **本地 Merula 基线**：`creep-crow/Merula` `main` @ `e8f5cac`（主体源码对比锚定 `52d83d8` + 合入 `ac0decb`/`d34101e`/`2954822`/`e8f5cac` 增量复核）
> - **上游对照目标**：`BestGreed/Native_Spatial_pipe` 全部三个活跃研发分支：
>   1. `alpha-dev` @ `c9449e6c8ad505db4eeedcec75c6a235b67eae41`（领先上游 `main` 23 commits / 86 files）
>   2. `OBR` @ `3d4c582a31c8d0f83483a097c4b0d8813b95a088`（基于 `alpha-dev` 之上 +1 commit / 56 files）
>   3. `codex/experimental-hoa-object-ingress` @ `64bf2683b4783b882df4f20d5f542aac7db4505a`（领先上游 `main` 8 commits / 163 files）
> - **关联文档**：[双耳架构与验收规格](./ARCHITECTURE.md) · [工程交接](./FOUNDATION-HANDOFF.md) · [Stitch 评审指南](./STITCH-LOOP-GUIDE.md) · [初版技术调研](./RESEARCH-REPORT.md) · [Phase 0 审计与 SOTA 方案](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md) · [当前验证记录](./VALIDATION.md)

### 透明兜底与多通道核验回执（`web-research` Protocol Receipt）

- **多通道执行**：本轮采用 **5 路 `Gemini Helium (High)`** 外部一手文献/标准/仓库核验 + **1 路 `Gemini Hydrogen (High)`** 独立事实与许可仲裁 + **4 路全栈源码审计**（经已认证 `gh` CLI 逐行剖析上游三分支，并对照本地 `d:\merula` 源码树）。
- **透明兜底声明**：当前执行环境未挂载 `cursor`（`cursor-bridge`）MCP，`local-basalt` 本地无审查网关不可用（未满足 1–2 路本地网关要求）；相关学术文献、官方规范、Rust/C++ 开源仓库与许可文本均通过直接 HTTP 200 抓取及一手源码审计交叉核验。未成功获取原文或受付费墙/反爬限制的条目全部单独列于 §6。

---

## 1. 基线定位与三分支架构拓扑

### 1.1 Merula 当前真实基线（`52d83d8` → `e8f5cac`）

`creep-crow/Merula` 源自公仓 `BestGreed/NativeSpatialPipe@5979c2d`，目前已独立演进出四项上游不具备的核心能力，并完成了双耳 Phase 0（P0）基础加固：

1. **双耳 P0 加固已落地**（`705a096`/`794062f`/`c73acf2`/`52d83d8`）：独立 `modules/binaural-renderer` 库与 `SceneIngest` 解耦入口、17 声道 `8.1.4.4` 静态床（`extended_bed = true`）、47/57 个 C ABI 导出与 `catch_unwind`、有限坐标/增益/非正规数防御、中矢面 ILD `< 0.01 dB` 对称修正、互补 M/S 交叉馈送、静态等响校准与 20 ms SLERP 模式切换、热路径栈门控（`Check-BinauralStack.py` 验证 `<= 16 KiB`，实测 `9,216 B` / `9,728 B`，`process_block` 链 `1,952 B`）、`profile-windows` 重解析点/单硬链/8.3 目录别名/`128 MiB` 句柄安全校验、以及 `host.zig` + `packet.rs` v4 原子实时 DSP/卷积/双耳热重载。
2. **输出池与 DSP 基础设施领先上游**：1,274 行带完整 SRC 与排空状态的 `wasapi_pool.cpp`；`modules/croksor/src/dsp/convolution.rs` 在 `2954822`（#171）升级为向量化实数 FFT + 通道错相 UPOLS（保留 `MAX_CONVOLUTION_L1_NORM = 32.0` 保护）；默认启用真峰值前瞻限幅器（`ceiling = 0.99`，`48f`）；全套 16 段 PEQ/FIR 卷积/预设/测试信号实时热重载与新版空间观测台 UI（`52d83d8`）。
3. **AoIP 稳态时钟与无锁捕获领先上游**：Inferno AoIP 已搭载 **AVX2+FMA 96-tap Kaiser-sinc 多相 PI-ASRC**（`SINC_HALF_WIDTH = 48`、512 相、`β = 11.5`、`cutoff = 0.458`、`±150 ppm` / `20 ppm/s`）、`status_v2` 与 `configFingerprint`；`pcm-capture` 已完成游标优先无锁重构（`4ada4d0`）；`module_guard` 强制安装根目录 DLL 隔离。
4. **双耳 P1–P3 仍为脚手架**：`binaural-renderer` 依赖仍只有 `rustfft 6.4.1` + `sofar 0.4.2`（尚无 `netcdf-reader`/`realfft`/`rubato`）；Path A 仍为 2-tap 合成核 + Lagrange + 48 kHz 固定正则 `sofa.rs`、`NearFieldDvf` 未实现；Path B `hoa_bus::project` 仍为标量投影（`magls_decoder_matrix()` 返回 `None`，4 阶无贡献）；Path C 仍为单声道发送 6 抽头 + 256-tap 白噪 FIR、`MeasuredRoom` 仍走 2ch 四滤波 WAV 矩阵；`hptf.rs` 未接入；头追仍返回 `ExternalTrackerUnavailable`；无 Windows 11 双重空间化检测。

### 1.2 上游三分支核心主线

| 上游分支 | 提交 SHA | 核心工程范围（不局限渲染） |
|---|---|---|
| **`alpha-dev`** | `c9449e6c` | ① 零外部 crate 纯 Rust **AES67 TX**（`modules/aes67/` + Zig/Web）；② **配置文档隔离、防重复键、防浮点静默精度丢失、文件写锁与 Web `OutputDrafts`**（`efc3439`..`902f9d3`）；③ **Win11 AppX 播放器配对身份表**（`ef34866`）与 `-10 dB` 余量（`38a027d`）；④ **PCM 转空间接管节拍重置**（`dda6464`）；⑤ **ROAR 1.2.1 + 7 份模块化 Opt5 补丁**（`c9449e6`）。 |
| **`OBR`** | `3d4c582a` | ① **`modules/tears-adapter/`**（自研 3OA MagLS 个性化 SOFA 解码与 480/960 UPOLA 卷积）；② `croksor/src/render/obr/{mod.rs,tracking.rs}`（OpenTrack 48B 环回 UDP 头追）与第 8 份补丁 `roar-1.2.1-obr.patch`；③ **立体声 ASIO/WASAPI Pool 加固**（`buffersReady`、`>48 kHz` 8 ms 队列下限、`nsp_asio_service_wait`、`wasapi_playback_fixture`）；④ 离线设备夹具 `obr_probe.zig`、`validate-tears` CLI 与 13 组多采样率/排空回归套件。 |
| **`codex/experimental-hoa-object-ingress`** | `64bf2683` | ① 去扬声器渲染器的 **`libiamf` v1/v2 元素边界 C ABI**（`nsp_iamf_transport.h`）+ GPL `NspIamfMft.dll` 静默时钟双路径 + 进程内 `IMFMediaSource`（`file-source.cpp`）+ 孤立 v3 480 帧周期打包器；② **LFE 超声频段（6–24 kHz）OFDM-DFT 隐写隧道**（`lfe_band.rs`/`lfe_carrier_v2.rs` + `OrderedCarrier`）；③ **3OA HOA + 动态 ADM 对象联合渲染**（`iamf.rs` 1358L + `iamf-native-elements.patch`）；④ **慢 AoIP 订阅隔离 + `aoip_resident.zig` 双锁交接 + 削波/`first_error`/慢流取证**（`3ff0250`）；⑤ `tools/hoa-adm/` 离线计量校验套件（BS.1770-5 7.1.4 + C `OAR` 对拍）与可视化契约扩展。 |

---

## 2. 七大子系统全栈深度对比

### 2.1 耳机双耳渲染：上游 `OBR` + `TEARS` vs Merula 混合引擎

#### A. 事实仲裁：`TEARS` 的真实身份与实现

经 OpenAlex、arXiv（`cat:eess.AS`）、Crossref、`crates.io` 及上游私有源码逐行交叉仲裁确认：

- **`TEARS` 并非已发表的学术术语或外部开源算法库**，而是 BestGreed 为 `modules/tears-adapter` 自拟的缩写（*Tailored Ear Acoustic Response Synthesis*，`Apache-2.0`、`edition = 2024`、`#![forbid(unsafe_code)]`，仅依赖 `realfft 3.5.1` [MIT] 与 `sofar 0.4.2` [MIT OR Apache-2.0]）。
- **SOFA 读取层（`src/sofa.rs`，531L）**：并非自写 HDF5 解析器，而是校验绝对路径/`.sofa`/`8..=128 MiB`/HDF5 魔数后委托给 **`sofar 0.4.2`**（与 Merula 当前版本相同）。支持 `SimpleFreeFieldHRIR`、`R=2`、`E=1`、`M ∈ [16, 65536]`、`N ∈ [1, 8192]`、`M*N*2 <= 32M`；但同样受限于类 `libmysofa` 语义，无法处理 HDF5 1.10+ Data Layout v4、Extensible/Fixed Array、Fletcher-32 及 4D `SingleRoomMIMOSRIR`（AES69 3D `Data.Delay`：`IRI`/`MRI`/`MRE`）。
- **拟合与卷积层（`src/magls.rs` 138L + `src/lib.rs` 240L）**：
  - 固定 **3OA ACN/SN3D（16ch）**，512 格（`16 × 32`）等面积分箱加权最小二乘（WLS），**未正则化 Cholesky**（仅在主元 $v \le 10^{-7} G_{00}$ 时拒绝）。
  - `Fit::Auto` 仅在 `relative_error > 0.02` 时触发 MagLS：硬编码 `1400..2000 Hz` 余弦过渡带、以 `k ∈ 3..k_1400` 聚合出**每耳单一全局复数相位步进 `step`** 做逐频点相位延续（引用 Schörkhuber DAGA 2018 / Hold DAGA 2023）、IFFT 后循环右移 `pad ≈ 1 ms` 并在外沿施加 $\sin^2$ Hann 窗。无时间/双耳对齐（非 BiMagLS）、无 DFEQ、无漫射场协方差约束（CC）、无 HpTF。
  - 运行时通过共享不可变 `Arc<Profile>` + 零分配 `realfft` UPOLA `Stage`（固定 `480/960` 点、`481` 频点，标量 `Complex32` FDL 累加，16 次前向 FFT + 2 次逆 FFT）输出双声道。
- **ROAR 挂接方式（`roar-1.2.1-obr.patch` + `obr/mod.rs`）**：绕过 `RoarRenderer`/`ObrImpl`，将私有 `AmbisonicEncoder`、`AmbisonicRotator`、`AmbisonicBinauralDecoder`、`bed_positions` 暴露出来，强制把全部对象、床和 LFE 编码进一个固定 3OA 场后再旋转解码。

#### B. 声学物理天花板与实证对比

- **3OA 空间混叠上限**：Berebi et al. (2025, ICASSP, `arXiv:2501.18224v1` Eq. 5) 与 Sochaczewska et al. (2026, `arXiv:2612.06005v1` Eq. 1) 均给出 $f_c = \frac{cN}{2\pi r} \approx N \times 624\text{ Hz}$（$r = 0.0875\text{ m}, c = 343\text{ m/s}$）。纯 3OA 在 **~1,872 Hz** 以上进入空间混叠区，普通 MagLS 仍存在高频耳廓凹槽与全局幅值保真权衡及中矢面极角/象限误差上升。
- **近场（`< 1 m`）失真**：Goldring et al. (2025, `arXiv:2507.15517v1`) 证实远场平面波模型进入近场后 `< 2 kHz` 误差显著增大，极近场（`0.15–0.20 m`）更是急剧恶化；而 ROAR `AmbisonicEncoder` 在 `d >= 0.1` 时完全忽略距离，仅在 `d < 0.1` 按 $(d/0.1)^l$ 粗暴衰减高阶 SH。
- **结论**：Merula 的 **混合式架构（Path A 全频带直达对象 + Spagnol 近场 DVF + Path B 3OA/4OA MagLS-PC/BiMagLS + SVD CovConst + Path C 动态房间/BRIR + Crossfeed + 6DoF + 17ch `8.1.4.4` + 原子 v4 热重载）** 在定位锐度、耳廓高频细节、近场精度、房间外化和许可独立性上具有决定性架构上限优势；绝不应退回纯 3OA OBR。

#### C. 源码实证的上游 `OBR`/`TEARS` 4 个明确 Bug 与 2 个硬伤

1. **Bug — LFE 被头追旋转且经耳廓滤波**：`roar-1.2.1-obr.patch:31-35` 与 `obr/mod.rs:188-199` 未过滤 `SP_LFE`，将 LFE 作为 `(0°, -30°)` 方向扬声器编入旋转的 3OA 场；转头时低频重低音偏往单耳并受 HRTF 衰减。
2. **Bug — `ListenerUp` 硬编码笛卡尔解析（`tears-adapter/src/sofa.rs:352`）**：`read(&up.values, Coordinates::Cartesian, ...)` 忽略球坐标 `ListenerUp`（及 AES69 继承自 `ListenerView` 的类型约定），遇到球面 `ListenerUp` SOFA 会静默算错听者姿态；且 `Coordinates::parse`（`:229-232`）拒绝 `deg, deg, m` 或混用单复数单位。
3. **Bug — 1.0° 旋转死区阶梯跳变（`ambisonic_rotator.rs:24,157`）**：ROAR 内置旋转器在角差 `< 1.0°` 时跳过更新且不推进 `current_rotation`，慢速转头（`< 100°/s`）产生 1° 顿挫跳变。
4. **Bug — 头追超时 10 ms 暴力甩回（`obr/tracking.rs:104-108`）**：OpenTrack 超过 `timeout_ms` 未发包后目标姿态瞬间复位单位四元数，在单个 10 ms 块内强行 SLERP 最多 180°。
5. **数学硬伤 — 未正则化 Cholesky（`sofa.rs:392-411`）**：零 Tikhonov 阻尼、容忍条件数高达 $10^7$（`v > 1e-7 * G_00`），真实底部缺失测点的 KEMAR/CIPIC/ARI SOFA（`el >= -40°`）极易出现下方增益爆炸或拒载；512 格粗分箱亦劣于 Merula 的 Fibonacci Voronoi。
6. **数学硬伤 — 每耳单一标量群延迟 `step`（`magls.rs:66-72`）**：在大 ITD 方向差或任何早期反射/BRIR 存在时崩溃（上游 `Test-Obr.py:278-279` 已自承此局限）；此外上游 3 个 OBR C ABI 导出（`report_v1`/`close_v1`/`delay_frames_v1`）缺少 `catch_unwind`，且无 Windows 符号链接/重解析点校验、无 `8.1.4.4`、无实时热重载。

#### D. 上游 `OBR`/`TEARS` 高 ROI 可借鉴清单

- **投影后多采样率 Blackman-sinc 重采样（`sofa.rs:105-110,194-202,460-478`）**：支持 `8–192 kHz`，在 WLS/MagLS 投影到 32 条 SH 核后再做 49-tap（`radius=24`）Blackman-sinc 重采样并乘 `cutoff/ratio` 脉冲增益修正，大幅降低控制线程加载耗时（可用于 Path B SH 核快速转换，Path A 仍配合 `rubato` 与精确时延缩放）。
- **负延迟与分数采样 `Data.Delay` + 耳序兼容（`sofa.rs:93-103,265-303,428-456`）**：负延迟统一做因果共移 `common = -min(0, min(delays))`、分数延迟做 25-tap DC 归一 Blackman-sinc、通过 `ReceiverPosition` Y 符号自动判别左右耳并内置 `ARI SOFA API <= 1.1.0` 反转兼容、完整处理 `ListenerPosition/View/Up`（移植时务必修复 `ListenerUp` 球坐标与单位解析 Bug）。
- **`Arc<Profile>` + 零分配 `realfft` UPOLA `Stage` + 1 ms 因果 $\sin^2$ Hann 窗外沿（`lib.rs`, `magls.rs`）**：直接改造实现 Merula 目前返回 `None` 的 `magls_decoder_matrix(3|4)`，并升级为**阶数加权 Tikhonov（`cond < 100`）+ 5-bin MagLS-PC / BiMagLS + DFEQ + SVD CovConst**。

---

### 2.2 扬声器渲染（OLR）：上游 ROAR 1.2.1 Opt5 vs Merula ROAR 1.1.0

| 对比维度 | 上游 `alpha-dev` (`c9449e6`) | Merula (`e8f5cac`) | 结论 |
|---|---|---|---|
| **锁定提交** | `AOMediaCodec/roar v1.2.1` (`9db9db327af0e578e0098fa4176cdb98f34b90bb`, 2026-12-18) | `v1.1.0` (`b3051102`) + 44 KB 单体 `roar-1.1-validated.patch` | **上游显著领先** |
| **补丁工程化** | 7 份独立可逆补丁（`host`/`recovery`/`realtime`/`silence`/`reuse`/`lookup`/`opt5`，`Build.ps1` 临时副本反向校验） | 单一大补丁，难升级 | **P1 应升级前 7 份（跳过第 8 份 `obr.patch`）** |
| **关键性能/修复收益** | ① `recovery` 修复 OAR #52 元数据断档报错；② `lookup` 在递增元素 ID 下由 $O(K^2)$ 降至 $O(\log K)$ 二分查找；③ `realtime` 复用单槽 `mono_position` 零分配；④ `opt5` 删冗余 `HashMap`、用 `Option` 替 `VecDeque`、`whole_mono` 直写 `group_scratch` 省去清零与拷贝；⑤ 上游 v1.2.1 自带 15–30% 动态对象提速。 | 缺失上述优化与 OAR #52 恢复 | **零冲突**（`whole_mono` 排除 `OutputLayout::Binaural`，且 Merula 双耳完全独立于 ROAR） |

---

### 2.3 空间 / IAMF / HOA+ADM 与 AppX PCM 输入管线

1. **确诊的 Merula 现存 Bug — Win11 AppX 播放器身份失配（`alpha-dev` `ef34866`，P0 立即修复）**：
   - 本地源码核实：Merula 的 `modules/pcm-capture/profile.generated.h:58` 已支持 Win11 `audiodg.exe` RSDS 键 `F531DD3F03E3E55E2F2C422E353AFECC1`，但 `modules/pcm-capture/first_party_player_identity.h:15-18` 仍硬编码唯一旧配对（`882DC2C4...` / `Audiosrv.dll` `4C7AF70B...`）。
   - 在运行 `F531DD3F...` + `Audiosrv.dll` `B850EA829E95999335FF17EB99F90C591`（虚表 `0x180958`/`0x180880`）的 Win11 上，`active_players()` 因 `strcmp` 失败静默返回空，导致 **Movies & TV (`ZuneVideo`) 与 Media Player (`ZuneMusic`) PCM 捕获失效**。
   - 上游 `ef34866` 仅 ~30 行配对表结构即可根治，且与 Merula 游标优先无锁 `pcm-capture`（`4ada4d0`）完全兼容。
2. **明确暂缓 — AppX 硬编码 `-10 dB` 余量（`alpha-dev` `38a027d`）**：
   - 上游因默认关闭输出限幅器而在 `pcm_capture.cpp` 对 AppX 流硬乘 `0.316227766f`（`-10 dB`）；Merula 默认开启真峰值前瞻限幅器（`0.99 / 48f`）且 `test_multi_capture.cpp:414` 断言单位增益。盲目移植会令 `ZuneMusic` 比 Win32 播放器静默小 10 dB，应**保持默认 0 dB，仅在实测削波时做成显式可配置项**。
3. **高价值修复 — PCM 切空间接管节拍重置（`alpha-dev` `dda6464`，P1）**：
   - Merula 的 `modules/croksor/src/input/unified_input.rs` 尚缺 `SpatialCadence` 与 `reset_pcm_cadence()`（`render_wake.rs` 亦缺 `timer_arm_attempts`）。当非 early-render 统一模式下 PCM 持有 `render_epoch`、空间流在中段接管时，会混吐旧相位残留 PCM 并在单次空间丢帧时立刻抢回时钟。
   - 上游 ~210 行 + 3 个确定性单测引入 `SpatialCadence`（前移 `render_epoch` `< 10 ms`、清空 8 条 PCM 队列并保留租约与 Joint 票据、最多放行 1 个 PCM 填充块、30 ms 后 `O(1)` 跳过空节拍防突发），移植干净无副作用。
4. **战略级多格式演进 — IAMF v2.0（Advanced-2）3OA HOA + 动态对象接入（`codex/experimental-hoa-object-ingress` `64bf268`）**：
   - **Windows OS 底层硬墙（Microsoft Learn 一手核验）**：
     - `ISpatialAudioClient` / `AudioObjectType` 仅有 `Dynamic` + 17 静态床（`8.1.4.4`）+ `StereoLeft/Right`，**零 HOA/Ambisonics 原生类型**；
     - MSIX `inProcessMediaExtension` 属微软非公开受限能力，`MicrosoftDocs/windows-dev-docs#60` 明确第三方连侧载均被拒绝；且 Win11 26200 原生 MP4 Source Reader 在流内 `stsd` 切换时不更新索引。
   - **上游技术拆解**：
     - **值得借鉴的核心资产**：`tools/hoa-adm/libiamf/` 去扬声器渲染器构建 `libiamf`（`67eaf127`）并暴露 **v2 元素边界 C ABI（`nsp_iamf_transport.h`）**（支持 28ch、`ChannelBased` + `SceneBased` 0–4OA + `ObjectBased`、Step/Linear/Bézier 事件、LPCM/Opus/FLAC），配合 `iamf.rs`（1358L）与 `iamf-native-elements.patch` 同组联合渲染 3OA HOA + 动态对象（1,083 万帧对拍 C `libiamf+OAR` 最大误差 `3.95e-7`）。
     - **Merula 差异化超越路径**：上游 `render_olr_sparse_valid` 显式拒绝 `OutputLayout::Binaural`。而 Merula 已将 `SceneIngest` 与渲染后端解耦——只需给 `binaural-renderer` 的 `SceneFrame` 增加可选 `hoa_scenes: &[HoaSceneSlice]`（0–4OA ACN/SN3D）并落写真正的 Path B HOA 总线 + MagLS 解码，即可让一套 IAMF v2 零分配接入管线**同时驱动扬声器 OLR 与高保真混合双耳（Path A 对象 + Path B 原生 HOA）**。
     - **原型雷区与红线（不可照抄）**：
       1. `lfe_band::decode()`、`lfe_carrier_v2::block_from_capture()` 和 `iamf.rs:757-758` **在实时音频线程存在 `Vec`/`Cow` 堆分配**，接入 Merula 前必须重构为预分配缓冲；
       2. `lfe_carrier_v2`（480 点 48 kHz LFE 的 `6–24 kHz` 超声 OFDM-DFT 隐写隧道，712 B LZ77+CRC32 载荷）硬锁 480 帧与 712 B 上限，且任何 Windows APO 触碰 LFE `> 6 kHz` 即 fail-closed 静音（仅在必须穿透非特权 UWP 播放器且无 IPC 时作为 P2 条件选项，并需等 v3 周期打包器拥有在线协议）；
       3. `lfe_carrier` v1（LFE 尾数最低位 hack）、`scene_ipc` 已被上游淘汰；`experimental-opus-flac.patch` 违反 IAMF 2.0 Advanced-2 规范；`modules/media-foundation/iamf/` 为 **GPL-3.0-or-later**，严禁链入 Apache-2.0 核心；`fdk-aac 2.0.3` 为非自由许可，Merula 默认构建应彻底排除。

---

### 2.4 网络传输与设备输出池（AES67 / Inferno AoIP / ASIO / WASAPI）

#### A. Apache-2.0 AES67 TX（`alpha-dev`）vs Merula Inferno AoIP

| 维度 | 上游 `modules/aes67/` (`alpha-dev`) | Merula Inferno AoIP (`e8f5cac`) | 融合研判 |
|---|---|---|---|
| **协议与许可** | 开放标准 **AES67 / PTPv2.0+v2.1 (`0x12`) / RTP L24&L16 / SAP / SDP / ST 2110-30**，**Apache-2.0、零第三方 crate**（源自 `ModerRAS/aes67-tx` / NSP PR #1），支持 Merging LKM (`M=0`)、SDP CRLF 清洗、会话级无常驻守护。 | 逆向 Dante TX（`inferno-windows` **GPL-3.0+ OR AGPL-3.0+** + `tokio` + patched `netdev`），需常驻守护进程。 | **AES67 在开放互通与 Apache-2.0 许可纯净度上完胜**，与 Dante 互补。 |
| **时钟匹配 / ASRC 质量** | **`clock_servo.rs` 采用 2 点线性插值**（`from + (to - from) * frac`），任何真实晶振频偏下均产生高频滚降与约 `-40 dB` 镜像失真；且 **4 ms ptime 下完全失效**（`engaged = rate==48000 && samples==48`），20 ppm 频偏下数分钟必欠载/溢出！ | **AVX2+FMA 96-tap Kaiser-sinc 多相 PI-ASRC**（512 相、`β=11.5`、`±150 ppm`、覆盖全包长）。 | **Merula 碾压级领先**。P2 引入 AES67 时**绝不原样上线 `clock_servo.rs`**，直接用 Merula 多相 ASRC 替换并覆盖 1 ms & 4 ms。 |
| **Windows 节奏与核耗** | `lowLatency` 1 ms 下**纯 QPC 忙等烧满 ~1.1 核**（换 50 µs p99）；`standard` 0.22 核但 p99 达 `1.17 ms > 1 ms`。提交队列为 `Mutex<VecDeque<f32>>` 有锁竞争。 | `sync_channel(32)` + 回收块池 + MMCSS Pro Audio。 | 引入 AES67 时改用**混合高分辨率定时 + 短自旋**（上游实测 0.42 核 @ 650 µs p99）并换无锁/双缓冲提交。 |
| **网络与模块安全** | `abi/mod.rs:342` 硬编码 `pinned_gm: None`（虽底层 `ptp::Config` 已支持），局域网任意 3 个 Announce 可劫持时钟；无 `module_guard` 白名单。 | `module_guard` 白名单隔离 DLL。 | 引入 Merula 时必须暴露可选 `aes67.ptp.pinnedGm` 并接入 `module_guard`。 |

#### B. Inferno AoIP 锁交接与故障取证（`experimental-hoa-object-ingress` `3ff0250`，P0 立即补齐）

Merula 在 AoIP 稳态时钟与弹性恢复上已大幅领先上游，但源码核实 Merula **缺失上游 `3ff0250` 补齐的 4 项生产可靠性工程**：

1. **`aoip_resident.zig` 双文件锁与精确退场等待**：`startup.lock` + `resident.lock` + `reuseOrRetire`（按精确 PID + 进程创建时间等待旧常驻进程退出），封堵 Merula 当前仅靠 owner 级互斥锁无法阻挡的“旧 owner 退场与新会话/standby 并发抢端口”竞态。
2. **`preS24Peak` / `clippedSamples` 计数**：在 `quantize_s24` 中记录量化前峰值与削波样点数。
3. **`first_error` 16 字取证快照**：在致命 `abort()` 前留存首个错误的完整诊断上下文。
4. **每流慢恢复跳帧遥测**：记录各订阅流的独立推进/淘汰计数并并入 Merula 的 `status_v2` / 健康 JSON。

#### C. 立体声 ASIO & WASAPI Pool（`OBR` `3d4c582`）

- **ASIO 三项加固（Merula `e8f5cac` 在 `d34101e` 清理旧 shim 后仍缺失，P1 借鉴）**：
  1. `buffersReady` 原子标志：在 `Render()` 遇到 `!active && buffersReady`（`stop()` 与驱动回调竞态）时显式清零半缓冲，杜绝尾音脉冲回放；
  2. 高采样率立体声队列下限：`sourceChannels == 2 && rate > 48000` 时 `SoftwarePeriods()` 强制至少 **8 ms**（`ceil(rate * 0.008 / bufferFrames)`），防止 96/192 kHz 欠载；
  3. 事件驱动回调等待：导出 `nsp_asio_service_wait` + `asio_control.zig` 动态查找 `usesCallbackWait()`，使 `output_control.zig` 跳过 1 ms 盲轮询。
- **WASAPI Pool**：Merula 1,274 行完整 SRC + 排空 WASAPI 池远超上游 279 行 48 kHz 池；但上游 `wasapi_playback_fixture.cpp`（用 `NSP_WASAPI_TEST_ENDPOINT` 注入 `317f` 非整除周期、在途 `ReleaseBuffer` 排空与 `AUDCLNT_E_DEVICE_INVALIDATED`）极适合作为离线回归夹具思路补充到 Merula `Wasapi` 套件。

---

### 2.5 配置文档安全、Web 草稿隔离与原子热重载（`alpha-dev` `efc3439`..`902f9d3`）

逐行核对本地 `d:\merula` 源码后确认：**上游 `alpha-dev` 修复的 7 个真实配置损坏/竞态缺陷中，Merula `e8f5cac` 仍存在 6 个**：

| # | 缺陷类别 | Merula `e8f5cac` 源码现状（已核实） | 上游 `alpha-dev` 修复机制 | 移植护栏（必须保留的 Merula 优势） |
|---|---|---|---|---|
| 1 | **非激活后端/禁用模块阻断启动** | `desktop_playback.zig:515` 非 AoIP 仍跑 `aoip_config.native()`；`:437,:544` 非 WASAPI 仍查端点冲突；`parse()`/`parseConfined()` 整包反序列化（`media_foundation.zig:53`/`aoip_resident.zig:168` 受累）。 | Schema 引导 `project()` + `disabledModule()` 前瞻 + `Document.discardValue()` 剥离休眠段（仍查 JSON 语法与重键），`wantsAoip()`/`mediaEnabled()` 轻量选择器。 | 保留 `parseConfined()`、`module_guard`，并将 `project()`/`disabledModule()` 扩展覆盖 `binaural`/EQ/卷积/预设块。 |
| 2 | **重复 JSON 键静默覆盖** | `web_host.zig:688,857` 与 `configuration.js:4741` 静默覆盖重复键（含 `\u006f` 转义重键）。 | `config_document.zig`（深度 `<= 128`）全层级拒绝解码后重复键，`web_host.zig` 报 `DuplicateField`，前端 `parseConfigJson()` 预检。 | 保留 Merula 双耳专属错误码与中英归因映射。 |
| 3 | **Web 保存静默浮点精度丢失** | `web_host.zig` 经 `std.json.Value`（`f64`）往返且省略 `raw`，修改无关字段会悄悄截断 >53-bit 整数或高精度小数。 | `config_document.zig` 以 `.number_string` 无损保存非 `i64` 数值；`GET` 返回 `.raw`；JS `checkedNumber()`/`decimalKey()` 校验无损往返，失败进入安全 `repairError`。 | 保留 Merula `applyDsp` 实时路径与 `editGeneration` 防重入。 |
| 4 | **`backend.zig` 启动与并发覆写竞态** | `backend.zig:819` `Controller.init()` 无条件 `writeJson`；`:1451` `configure` **无锁、无版本比对**直接覆盖 `config.json`，冲掉 Web 并发保存。 | `config_file.zig`（共享 `.web.lock` `WriteLock` + `MoveFileExW` 无覆盖 `publishIfMissing` + `RevisionConflict` 检查）。 | 保留 `host.zig` + `packet.rs` v4 原子热重载事务（上游仍为 `saved-only`）。 |
| 5 | **跨输出后端草稿隔离不足** | 已有 `rendererDrafts`（扬声器 vs 双耳）与 `editGeneration`，但缺 `asio`/`aoip`/`wasapi` 级 `OutputDrafts`，`prepare()` 强建空 `aoip`，`toJson`/`fromJson` 不提示即覆盖 `rawDirty`/`rendererDrafts`。 | `OutputDrafts` + `switchRenderer` 缓存各后端未保存草稿，提交时原样保留未激活段（区分缺省与 `null`），`applyJson()` / `toJson()` 冲突确认，保存应答不重刷焦点。 | 与 Merula 现有 `rendererDrafts` / `preservedOutputLayout` 合并统一。 |
| 6 | **默认 JSON 冗余 `null` 膨胀** | `web_host.zig:158` 输出 `"aoip":null,"wasapi":null,...`。 | `.emit_null_optional_fields = false`。 | 直接同步。 |

---

### 2.6 头追、遥测可视化契约与共同盲区

- **OpenTrack 轻量 Producer（`OBR` `obr/tracking.rs` 196L，P2）**：仅绑定 `127.0.0.1` loopback、严格 48 B LE `f64[6]`、校验有限与 `|deg| <= 360`、3-bit 轴反转、独立线程 + 遥测计数（`fresh`/`fault`/`received`/`rejected`）。可作为轻量 UDP 接入层喂给 Merula 更强的 **6DoF `AtomicHeadPoseSlot`（`Snapshot<9>` + `Acquire/Release`）**，同时**修复上游 10 ms 暴力甩回**（改为平滑指数/SLERP 回归 + 快捷键回中 + `<= 15 ms` 阻尼预测），不引入 ROAR 1.0° 死区。
- **可视化契约（`experimental-hoa-object-ingress`，P1/P3）**：上游在 `contracts/visualization/v0/schema.json` 增加了 `hoaInput`、`lastBlockFrames`、`tap.gainMode += "mixed"` 并在路由态提供 `iamfIngress`。Merula 借鉴时应将 `hoaInput` 泛化为 **0–4OA 可变阶数**（避免上游硬编码 3OA）。
- **双方共同盲区（Merula 超越行业的关键切入点）**：截至当前基线，**上游三分支与 Merula `e8f5cac` 均未实现 Windows 11 双重空间化检测**（WinRT `SpatialAudioDeviceConfiguration::GetForDeviceId` + `ISpatialAudioClient::GetMaxDynamicObjectCount`）。Merula 按既定 P2 计划优先落地此项即可形成显著产品护城河。

---

### 2.7 离线计量验证资产与许可/专利红线

#### A. 高价值离线测试与计量资产（零硬件依赖、可入 CI）

1. **`tools/hoa-adm/measure_scene_loudness.py`**（`hoa-object`）：精确双精度 ITU-R BS.1770-5 Annex 1+3（7.1.4 环绕 `SL/SR = 1.41`、LFE 权重 `0`、997 Hz 自检 + FFmpeg 交叉核验），可直接用作 Merula G7 与多声道参考校准的独立预言机（oracle）。
2. **`tools/hoa-adm/oar_reference/`**（`hoa-object`）：与标准 C `OAR`/`libiamf` 做 ULP 级数值对拍，用于验证 ROAR 1.2.1 Opt5 与 IAMF 元素解包无回归。
3. **`Test-TearsFit.py`（`m % 11 == 5` 10-in-11 留出法）+ `obr_probe.zig` / `Test-ObrDevices.py`（13 组 44.1–192 kHz ASIO & WASAPI 排空竞态）+ `main.zig validate-tears`**（`OBR`）：可改造为 Merula 的 `validate-binaural` CLI、CI 内置 3OA/4OA 合成球头 SOFA 留出门禁（补齐上游未测的 LFE 头转不变性、2OA/3OA/4OA 误差、球面 `ListenerUp`、底部截断条件数与 CJK 路径测试）以及多采样率/排空离线回归。

#### B. 许可与专利合规红线总表（已源码核验，非正式法务意见）

| 上游资产 / 依赖 | 核验许可证 | 对 Merula（Apache-2.0 主仓）的合规边界 |
|---|---|---|
| `modules/tears-adapter/`、`modules/aes67/`、配置安全栈、`ef34866`、`dda6464`、`aoip_resident` 锁/诊断、`tools/hoa-adm/` 脚本、ASIO/WASAPI 测试夹具 | **Apache-2.0**（含 `ModerRAS` PR #1 §5 明确授权；`aes67` 零外部 crate，`tears-adapter` 仅 MIT/Apache-2.0 依赖） | **100% 兼容可借鉴**；按 Apache-2.0 §4 在 `NOTICE`/`MODIFICATIONS.md` 及改动文件头保留 `BestGreed/NativeSpatialPipe` / `ModerRAS` 署名与变更说明。 |
| `AOMediaCodec/roar` (`v1.2.1`) + 7 份 OLR 补丁、`AOMediaCodec/libiamf`、`AOMediaCodec/oar` | **BSD-3-Clause-Clear + AOM Patent License 1.0** | 与 Merula 现有 ROAR 1.1 同协议；保留 `LICENSE` + `PATENTS` 及 `THIRD_PARTY_NOTICES.md`。**注意**：AOM 专利授权限定符合规范的 `Implementation` 且含互惠/防御性终止条款（§1.2.1/§1.3），**切勿用 `roar-1.2.1-obr.patch` 绑死 Merula 双耳核心**。 |
| `netcdf-reader 0.13.1`、`rustfft 6.4.1`、`realfft 3.5.1`、`libopus` / `libFLAC` | **MIT / Apache-2.0 / BSD-3-Clause** | 纯宽松许可，可直接用于 Apache-2.0 核心。 |
| `modules/media-foundation/iamf/`、`modules/inferno-windows/` | **GPL-3.0-or-later**（Inferno 含 `OR AGPL-3.0-or-later`） | 严格隔离在独立模块边界内，**严禁链入 Apache-2.0 `croksor` 或 `binaural-renderer`**。 |
| `fdk-aac 2.0.3`、`FIocker/aap-head-tracker` | 非自由 Fraunhofer FDK 许可 / GPL | **严禁纳入 Merula 默认构建或随包分发**。 |

---

## 3. 按 Merula 现有 Phase 分期落地的借鉴总表

| Merula 阶段 | 借鉴 / 改造项 | 来源分支 | 目标路径（`d:\merula`） | 负责 Loop / 轨道 | 关键注意事项与护栏 |
|---|---|---|---|---|---|
| **P0 维护加固** | Win11 AppX 配对身份表（`ef34866`） | `alpha-dev` | `modules/pcm-capture/{first_party_player_identity.h,pcm_capture.cpp}` | Loop 4 `IVUmqCctgM0` / 平台维护 | 仅增补 `F531DD3F...`/`B850EA82...` 配对表；**暂缓 `38a027d` 硬编码 `-10 dB`**。 |
| **P0 维护加固** | 配置隔离 + 防重键/无损精度 + `WriteLock`（`1fc2d36`/`5d167ea`/`902f9d3`） | `alpha-dev` | `modules/zig-scheduler/{config_document,config_file,desktop_playback,web_host,backend}.zig` + `configuration.js` | Loop 4 `IVUmqCctgM0` / 安全轨道 | **保留** `parseConfined()`、`module_guard`、v4 原子热重载与 `binaural`/DSP 段落投影。 |
| **P0 维护加固** | `aoip_resident` 双锁交接 + 削波/`first_error`/慢流取证（`3ff0250`） | `hoa-object` | `modules/zig-scheduler/aoip_resident.zig`、`modules/croksor/src/output/network.rs` | Loop 4 `IVUmqCctgM0` / 平台维护 | 与 `configFingerprint` 及 `status_v2` 融合。 |
| **P1 核心定位** | 多采样率投影后重采样、负/分数 `Data.Delay`、ARI<=1.1 兼容 + `Arc<Profile>`/UPOLA `Stage` 骨架 | `OBR` | `modules/binaural-renderer/src/{sofa,hoa_bus,lib}.rs` | Loop 1 `zpm0_WtiI6Y` | **修复上游 `ListenerUp` 球坐标 Bug**；用 **Tikhonov (`cond<100`) + BiMagLS + DFEQ + SVD CovConst** 取代未正则 Cholesky 与单一全局群延迟；长期以 `netcdf-reader 0.13.1` 覆盖 4D/HDF5 v4。 |
| **P1 核心定位** | 10-in-11 SOFA 留出法门禁 + LFE 头转不变性断言 | `OBR` | `modules/binaural-renderer/tests/`、`tools/ci/` | Loop 1 `zpm0_WtiI6Y` | 使用 CI 内置合成 3OA/4OA 球头 SOFA（不依赖本机私有文件），强制验证 2OA/3OA/4OA 与 LFE 严格零旋转。 |
| **P1 平台协同** | ROAR 1.2.1 + 7-Patch Opt5（`c9449e6`）+ PCM 切空间节拍重置（`dda6464`）+ ASIO 立体声三件套 | `alpha-dev` + `OBR` | `modules/croksor/`、`work/roar`、`modules/audio-backends/src/asio_backend.cpp`、`asio_control.zig` | Loop 4 `IVUmqCctgM0` + 性能轨道 | **只取前 7 份 OLR 补丁，跳过 `obr.patch`**；ASIO 补齐 `buffersReady`、`>48 kHz` 8 ms 下限与 `nsp_asio_service_wait`。 |
| **P1/P2 战略扩展** | `libiamf` v2 元素边界 + 零分配 `iamf.rs` 接入 `SceneIngest`（`SceneFrame::hoa_scenes`）+ `oar_reference/` 对拍 | `hoa-object` | `modules/croksor/src/input/scene_ingest.rs`、`modules/binaural-renderer/src/scene.rs`、`tools/hoa-adm/` | Loop 1 `zpm0_WtiI6Y` + Loop 4 `IVUmqCctgM0` | **必须消除实时线程 `Vec`/`Cow` 堆分配**；仅启用 LPCM/Opus/FLAC，排除 `fdk-aac` 与 `experimental-opus-flac.patch`。 |
| **P2 外化与追踪** | OpenTrack 环回 UDP Producer + `measure_scene_loudness.py` BS.1770-5 校准 + WASAPI 排空夹具 | `OBR` + `hoa-object` | `modules/binaural-renderer/src/pose.rs`、`modules/zig-scheduler/binaural.zig`、`modules/audio-backends/tests/` | Loop 2 `HqZTNO6vfrA` | 复用 Merula 6DoF `Snapshot<9>`；**禁用 10 ms 暴力甩回与 1.0° 死区**；同时落地**双方皆缺的 Win11 双重空间化检测**。 |
| **P2 开放网络** | Apache-2.0 AES67 TX 输出后端（融合 Merula AVX2 多相 ASRC） | `alpha-dev` | `modules/aes67/`、`modules/zig-scheduler/aes67_*.zig` | Loop 4 `IVUmqCctgM0` / 平台扩展 | **严禁原样上线 `clock_servo.rs` 线性插值**——必须替换为 Merula AVX2 96-tap Kaiser-sinc ASRC 并覆盖 4 ms ptime；暴露 `pinnedGm` + `module_guard`；优化混合自旋降低核耗。 |
| **P3 体验与遥测** | `OutputDrafts` 跨输出草稿隔离 + `validate-binaural` CLI + 泛化 0–4OA `hoaInput`/`iamfIngress` 遥测 | `alpha-dev` + `OBR` + `hoa-object` | `modules/visualization-frontend/configuration*.js`、`modules/zig-scheduler/main.zig`、`contracts/visualization/v0/schema.json` | Loop 3 `RKawVBD_8hk` | 保留 `rendererDrafts`、EN/ZH 100% 键对齐与 WCAG 2.2 AA 对比度。 |

---

## 4. 明确避坑清单（DO NOT COPY）

1. **严禁以 `roar-1.2.1-obr.patch` 或纯 3OA `TEARS` 替代 `modules/binaural-renderer`**：会引入 1.87 kHz 空间混叠上限、LFE 头转偏耳 Bug、1.0° 旋转死区、无近场/房间/BRIR 能力以及 AOM Patent License 1.0 耦合与上游补丁漂移。
2. **严禁原样移植 `modules/aes67/src/clock_servo.rs`**：2 点线性插值在真实频偏下引入约 `-40 dB` 镜像失真，且 4 ms ptime 完全失灵；1 ms `lowLatency` 忙等烧满单核。
3. **严禁将 `lfe_band.rs`/`lfe_carrier_v2.rs`/`iamf.rs` 的实时线程 `Vec`/`Cow` 堆分配带入音频回调**。
4. **严禁默认启用 `38a027d` 硬编码 `-10 dB` AppX 衰减**（与 Merula 默认真峰值限幅器冲突，导致 `ZuneMusic` 静默低 10 dB）。
5. **严禁在 `sofa.rs` 复制上游 `ListenerUp` 硬编码笛卡尔解析 Bug、未正则 Cholesky（`cond ~ 10^7`）及每耳单一标量群延迟 `step`**。
6. **严禁投入 MSIX `inProcessMediaExtension`（微软策略封锁第三方与侧载）、`lfe_carrier` v1、非规范 `experimental-opus-flac.patch`、非自由 `fdk-aac`，或把 GPL `modules/media-foundation/iamf/` 链入 Apache-2.0 核心**。

---

## 5. 依据（均已直接抓取或源码核验）

### 5.1 仓库源码证据

- 上游私有仓库 `BestGreed/Native_Spatial_pipe`（经认证 `gh api` 逐文件核验）：`alpha-dev@c9449e6c`、`OBR@3d4c582a`、`codex/experimental-hoa-object-ingress@64bf2683`。
- 公开上游仓库与 PR：`https://github.com/BestGreed/NativeSpatialPipe/pull/1#issuecomment-7094470762`、`https://github.com/ModerRAS/aes67-tx`。
- 本地仓库 `d:\merula`（`creep-crow/Merula` `main@e8f5cac`）：`modules/binaural-renderer/`、`modules/croksor/`、`modules/pcm-capture/`、`modules/audio-backends/`、`modules/zig-scheduler/`、`modules/visualization-frontend/`、`docs/binaural/`。

### 5.2 学术文献与开源工程一手链接（均 HTTP 200 核验）

- Berebi, Brinkmann, Weinzierl, Rafaely (2025), *Ambisonics Binaural Rendering via Masked Magnitude Least Squares*, ICASSP 2025, `https://arxiv.org/abs/2501.18224` (DOI `10.1109/ICASSP49660.2025.10889034`)
- Goldring, Ben Hur, Alon, Rafaely (2025), *Binaural Signal Matching with Wearable Arrays for Near-Field Sources*, `https://arxiv.org/abs/2507.15517`
- Sochaczewska et al. (2026), *Perceptually-Driven Tuning of the Open Binaural Renderer*, `https://arxiv.org/abs/2612.06005`
- Engel, Goodman, Picinali (2022), *Acta Acustica* 6:4, DOI `10.1051/aacus/2021055`; Berebi et al. (2024), *IEEE/ACM TASLP* 32:959–972, DOI `10.1109/TASLP.2023.3345140`; Zaunschirm et al. (2018), *JASA* 143(6):3616–3627, DOI `10.1121/1.5040489`; Himmelein et al. (2025), *JAES* 73(11):722–733, DOI `10.17743/jaes.2022.0237`; Martin et al. (2024), `https://doi.org/10.48550/arxiv.2411.10375`; Shariat Panah et al. (2025), *BINAQUAL*, `https://arxiv.org/abs/2505.11915`; Ivanic & Ruedenberg (1996 + **1998 勘误**), DOI `10.1021/jp953350u` / `10.1021/jp9833350`.
- AOMedia & Eclipsa：`https://aomediacodec.github.io/iamf/v2.0.0.html`、`https://aomedia.org/specifications/oar/1.0.0/`、`https://github.com/AOMediaCodec/roar` (`v1.2.1`)、`https://github.com/AOMediaCodec/libiamf`、`https://github.com/AOMediaCodec/iamf-tools` (`v4.2.0`)、`https://github.com/google/obr`、`https://eclipsaaudio.com/`、`https://github.com/google/eclipsa-audio-plugin/releases/tag/v1.5.1`、`https://github.com/google/eclipsa-studio`.
- Microsoft Learn：`https://learn.microsoft.com/en-us/windows/win32/winsock/winsock-timestamping`、`https://learn.microsoft.com/en-us/windows/win32/api/timeapi/nf-timeapi-timebeginperiod`、`https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient3-initializesharedaudiostream`、`https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclock-getposition`、`https://learn.microsoft.com/en-us/windows/win32/api/spatialaudioclient/ne-spatialaudioclient-audioobjecttype`、`https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftregisterlocal`、`https://learn.microsoft.com/en-us/windows/win32/medfound/protected-media-path`、`https://github.com/MicrosoftDocs/windows-dev-docs/issues/60`.
- SOFA / HDF5 / AoIP：`https://www.sofaconventions.org/mediawiki/index.php/SimpleFreeFieldHRIR`、`https://www.sofaconventions.org/mediawiki/index.php/SingleRoomMIMOSRIR`、`https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t4.html`、`https://github.com/hoene/libmysofa`、`https://crates.io/api/v1/crates/netcdf-reader`、`https://crates.io/api/v1/crates/sofar`、`https://github.com/bondagit/aes67-linux-daemon`、`https://github.com/soundondigital/ravennakit`、`https://github.com/teodly/inferno`、`https://github.com/pendulum-project/statime`.

---

## 6. 未覆盖 / 存疑 / 待实机实测项

1. **付费墙与反爬限制**：`aes.org`、`support.getdante.com`、IEEE Xplore 部分全文以及 Intel/Realtek 消费级网卡 NDIS 时间戳矩阵页返回 HTTP 403，本报告均未采信未经原文核验的二手数值。
2. **`arXiv:2612.06005v1` 预印本内部矛盾**：5.1 节与 6 节在 Drama 样本 3OA vs 7OA 偏好描述上自相矛盾，且该文仅测 7.1.4 声道与非个性化 HRTF，未覆盖动态对象、个性化 SOFA 与近场。
3. **Rust `roar v1.2.1` Windows x86_64 AVX2 绝对基准缺失**：上游仅公开 C++ `AOMediaCodec/oar` 在 Apple M5 Pro 的单元素 CPU/内存缩放表与 `roar` 相对提速百分比；Merula 升级 ROAR 1.2.1 Opt5 前后须在本机实测回归。
4. **真实商业/科研 `.sofa` 文件头未逐一 `h5dump`**：HUTUBS/ARI/Aural ID 的具体 HDF5 Superblock/Filter/`ListenerView` 组合须在 Merula P1 切换到 `netcdf-reader 0.13.1` 时以离线样本集实测回归。
5. **消费级网卡 AES67 实测与法务终审**：Intel I219/I225 或 Realtek RTL8125 上混合自旋 + AVX2 多相 ASRC 的长时抖动/核耗基线需实机测量；AOM Patent License 1.0 在商业分发下的具体边界应以知识产权法务意见为准。
