# Merula 旗舰双耳空间音频引擎工程架构规格说明书

> **目标基石仓库**：`creep-crow/Merula`（`HEAD = 7643ac6`，Apache-2.0，Rust `1.97.1` Edition 2024 + Zig `0.13.0` + C++20 + Vanilla WebGL2）
> **架构定位**：全能旗舰桌面空间音频双耳引擎（All-Round Flagship Binaural Engine）
> **配套文档**：一手技术调研与学术/商业依据见 [`RESEARCH-REPORT.md`](./RESEARCH-REPORT.md)；代码脚手架、类型契约与逐文件集成清单见 [`FOUNDATION-HANDOFF.md`](./FOUNDATION-HANDOFF.md)；专用 Stitch 协同工作区指南见 [`STITCH-LOOP-GUIDE.md`](./STITCH-LOOP-GUIDE.md)。

---

## 1. 产品定位、设计哲学与三模式等响度瞬时 A/B 切换架构

### 1.1 旗舰产品定位（三位一体全场景覆盖）
Merula 下一代双耳引擎构建为 **100% Apache-2.0 纯 Rust** 独立核心 crate（`modules/binaural-renderer` / `nsp-binaural`），以一等公民 `Backend::Binaural` 直接接入 `modules/croksor`，一举打通以往割裂的三大场景：
1. **专业混音/母带参考监听**：系统级零侵入渲染（永不挂载 DAW Master 总线、杜绝误导出污染成品），提供零染色交叉馈送与实测控制室 BRIR 双重审校；
2. **Dolby Atmos / 多声道沉浸影音**：直接消费 `modules/media-foundation`（E-AC-3/JOC & TrueHD）与 `modules/pcm-capture`（含可选 `semantic-separator` + `FreeSurround` 480/240 立体声上混）输出的 12ch `7.1.4` / 17ch `8.1.4.4` 床层与动态 3D 对象，彻底消除 Apple/Dolby 制作端与消费端翻译割裂；
3. **Windows 原生 128–160 动态对象游戏与 400 Hz 头追**：通过 `modules/native-capture` + `modules/native-receiver` 绕开 Windows SFX/MFX/EFX APO 隔断，直接接收最多 **160 个未量化 3D 坐标动态对象**（保留原始半径与负高度）并直连 400 Hz USB-IMU 头追与 WASAPI 独占 `2.67 ms` / ASIO 超低延迟输出。

### 1.2 响度严格对齐的三模式瞬时 A/B 切换架构
所有模式均在渲染输出进入 `output_processing::Processor` 之前执行 **`ITU-R BS.1770-5` 集成响度对齐（误差 `≤ ±0.5 LU`，独立 LFE 权重 `G_LFE = 0`）**，并在音频线程以 20 ms 等功率余弦交叉淡化（equal-power raised-cosine crossfade）完成零爆音瞬时热切换：

| 模式 | 工程代号 | 声学拓扑与目标对标 | 核心解决痛点 | 典型使用场景 |
|---|---|---|---|---|
| **模式 1** | `ReferenceCrossfeed` | **CanOpener 级零染色纯交叉馈送**（无房间 IR、无早反射梳状滤波、全频最小相位透明频响 + 可调 Crossfeed Realism/Amount/Angle + 独立 L/R M/S 监控） | 彻底消除劣质虚拟房间梳状滤波与“塑料感”，让混音/母带师安心判断中低频平衡、瞬态与单声道兼容 | 混音/母带平衡校验、与模式 2/3 一键等响度 A/B 排障 |
| **模式 2（旗舰默认）** | `DynamicHybridSpatial` | **混合对象直通（Path A）+ 3OA/4OA MagLS/BiMagLS 床总线（Path B）+ 三轨物理动态房间 SDN/FDN（Path C）+ 400 Hz 3DoF/6DoF 头追** | 打破“定位—算力—音色”死三角：前景对象零 HOA 混叠、远场/床层恒定算力、动态头动与实房 RDE 对齐彻底击碎头中定位（IHL） | Dolby Atmos 电影/音乐、128–160 动态对象 PC 游戏、日常沉浸监听 |
| **模式 3** | `MeasuredControlRoomBrir` | **Impulcifer / Smyth 级实测控制室 BRIR 引擎**（原生加载多通道 Impulcifer 32-bit BRIR WAV 与 AES69-2022 `SingleRoomMIMOSRIR` `.sofa` + 可选 RT60 衰变裁剪 + 3DoF 头部朝向插值/多朝向 BRIR 切换） | 复刻 Smyth Realiser A16 级“摘下耳机如听真实音箱”的个体控制室物理还原，以 1% 成本摆脱硬件盒与 HeSuVi 7.1 静态牢笼 | 专业虚拟控制室混音翻译、实测个人房间的极致外化回放 |

---

## 2. 端到端系统信号流与 Merula 精准接入架构

### 2.1 端到端完整信号拓扑（`SceneIngest` → `Backend::Binaural` → `output_processing` → 2ch 输出）

```text
[1. UNIFIED INGRESS & SCENE EXTRACTION] (48 kHz, 480 frames / 10 ms QPC-aligned period)
  ├─ native-capture (audiodg.exe hook) -> native-receiver (<=16 PriorityRoutes, bit63 discontinuity lease)
  ├─ media-foundation MFT (E-AC-3/JOC, TrueHD -> ISpatialAudioObjectRenderStream)
  └─ pcm-capture (WASAPI queue + AVX2 sinc SRC -> 7.1.4 fold + optional Joint semantic-separator + FreeSurround)
          │  Unified 16 lanes (lanes 0..8 spatial, lanes 8..16 PCM), CompactStorage (zero audio-thread alloc)
          ▼
[2. RENDERER-AGNOSTIC SCENE INGEST] (extracted from modules/croksor/src/packet.rs:517-1122)
  SceneIngest -> DecodedBlock / SceneFrame:
   • Active dynamic objects (<=160 standard / <=64 compact): raw unquantized [f64; 3] XYZ (preserves radius & negative elevation),
     gain, slot generation ID, source-lease discontinuity fade flags, planar &[f32] PCM (480f)
   • Static bed channels: 12-ch 7.1.4 (expandable to 17-ch 8.1.4.4 without premature 7.1.4 folding) + upmixed_bed
   • Discrete LFE channel (.1): strictly tagged non-spatial, isolated from directional & reverb paths
   • Pre-DSP Telemetry tap -> NSPO (3D object telemetry)
          │
          │  + Lock-free AtomicHeadPoseSlot (@ 400 Hz IMU / OSC / OpenTrack / optional MediaPipe)
          ▼
[3. FIRST-CLASS Backend::Binaural(BinauralEngine)]  (modules/binaural-renderer -> modules/croksor/src/render/backend.rs)
  ┌───────────────────────────────────────────────────────────────────────────────────────────────┐
  │ Mode Router (BS.1770-5 loudness-matched, 20 ms equal-power crossfade):                        │
  │  [1] ReferenceCrossfeed         : Zero-coloration min-phase crossfeed (bed + objects -> 2.0)  │
  │  [2] DynamicHybridSpatial       : Path A (Top-K Direct Objects)                               │
  │                                 + Path B (Bed + Overflow -> 3OA/4OA AmbiX MagLS/BiMagLS)      │
  │                                 + Path C (3-Track Anechoic / 1st-Order SDN / 4-8 line FDN)    │
  │                                 + Strict Non-Spatial LFE Bypass                               │
  │  [3] MeasuredControlRoomBrir    : Impulcifer WAV / SOFA 2.1 SingleRoomMIMOSRIR UPOLS/NUPOLS   │
  └───────────────────────────────────────────────────────────────────────────────────────────────┘
          │  Zero-alloc lease into preallocated 2-channel output_pool::Block (id: "2.0", channels: 2)
          │  Pre-DSP output tap -> NSPT (2ch) + BinauralMetrics (ITD/ILD/IC/SE/HeadPose) -> Observatory WebGL2
          ▼
[4. CROKSOR EXISTING 2-CH OUTPUT PROCESSING & HPTF BENCH] (modules/croksor/src/dsp/output_processing.rs & convolution.rs)
  * Unlock outputProcessing minItems: 8 -> 2 & lift configuration.js:2116 outputBackend !== 'wasapi' gate!
   (1) Hardware-volume 2-band Equal-Loudness (lsac-adapter/loudness.rs, optional)
   (2) Online TestSignalGenerator (pink/white/sine, 1-8 kHz ear-canal sweep & L/R balance wizard)
   (3) Gain Staging: smoothed master * trim[L/R] * mute_mask * invert_mask
   (4) L0 Parametric HpTF EQ (EqState SoA biquads: AutoEq MIT / B&K 5128 <-> GRAS 45CA / DFMod-Harman shelves)
   (5) L1 Regularized Minimum-Phase HpTF Inverse FIR (existing zero-latency UPOLS ConvolverBank, <=65,536 taps/ch!)
   (6) Per-channel fine Delay (0..1000 ms)
   (7) Channel-Linked 4x Oversampled True-Peak Lookahead Limiter (ceiling <= -1.0 dBTP, default 48f = 1 ms)
   (8) OS Double-Spatialization Detector (warns if downstream Windows Sonic / Dolby Access / DTS APO is active)
          ▼
[5. ULTRA-LOW-LATENCY 2-CH OUTPUT BACKENDS]
   ├─ WASAPI Exclusive (NSP.WasapiOutput.dll, Apache-2.0): 2ch stereo, min 128 frames (2.67 ms @ 48 kHz), HW vol readback
   ├─ ASIO 2-ch        (NSP.AsioOutput.dll, GPL-3.0 isolated DLL): pro DAC/headphone amp, TPDF dither
   └─ AoIP 2-ch        (inferno_aoip, optional Dante headphone monitor feed, AVX2+FMA sinc ASRC)
```

### 2.2 为什么必须新增 `Backend::Binaural` 而非复用 `Backend::Lsac` 或 `aom-roar` OBR？
1. **`Backend::Lsac` 的结构性缺陷**：现有 `Lsac`（`modules/croksor/src/render/backend.rs:60-66`）面向笔记本近场外放，强行包裹 `Roar` 或 `Lira` 先将全部 160 个 3D 对象量化压平至 12 声道 `7.1.4` 网格，再经静态 24 滤波器 `NSPNBF01`（≤4096 taps）卷积输出。它彻底销毁了原始 3D 坐标、距离与仰角，无 SOFA、无动态房间、无头追、无 HpTF，且被 `playback.schema.json:1296-1325` 死锁在 `wasapi + 7.1.4`。因此 `Lsac` 仅保留作向后兼容的笔记本外放路径，**严禁在其上魔改耳机双耳引擎**。
2. **`aom-roar` OBR 的源码级上限证明（仅作基线对照，绝非终极上限）**：经对 `AOMediaCodec/roar` (`v1.2.1`，Merula 锁定提交 `b3051102`) 源码核验，`ObrImpl` 在 5 个关键维度远低于旗舰要求（详见 §6 对比表），因此仅可作为离线自动化测试中的对照基准，Merula 旗舰引擎必须以 `modules/binaural-renderer` 原生实现。

---

## 3. 各级 DSP 核心数学模型与工程规格（Exact Mathematical & DSP Specification）

### 3.1 坐标约定、球谐归一化边界与 3DoF/6DoF 头姿变换
- **统一内部坐标系（AmbiX / ITU-R BS.2051 标准）**：水平方位角 $\phi = 0^\circ$ 为正前方，**逆时针向左侧为正（$+90^\circ$ 为正左）**；仰角 $\theta_{\text{el}} = 0^\circ$ 为耳平，**向上为正（$+90^\circ$ 为正顶）**；极角（倾角）$\theta = \frac{\pi}{2} - \theta_{\text{el}}$。
- **输入坐标映射（严禁提前丢弃半径与负高度）**：`CaptureInput::property()` (`modules/croksor/src/input/capture_input.rs:6-15`) 保留 Windows Spatial Audio 原始 `[x, y, z]`（单位米或归一化坐标，保留 $r = \sqrt{x^2+y^2+z^2}$ 与负高度）；进入 `BinauralEngine` 前先在世界系完成 6DoF 平移（若有）与 3DoF 头部逆旋转：
  $$\mathbf{p}_{\text{head}} = \mathbf{R}_q^{-1}\,(\mathbf{p}_{\text{world}} - \mathbf{p}_{\text{listener}})$$
  其中旋转矩阵严格遵循 `ISO/IEC 23008-3:2022` Annex I（pp. 858–859）内禀 `z-x-y` 顺序 $T_{\text{rot}} = T_z(\alpha_{\text{yaw}})T_x(-\theta_{\text{pitch}})T_y(-\beta_{\text{roll}})$，内部以单位四元数 $q = (w, x, y, z)$ 表示避免万向锁。
- **严防 `SN3D` / `N3D` 混用红线**：
  - Merula 内部 HOA 总线统一采用 **AmbiX（ACN 通道序 + SN3D 归一化）**，完整 $N$ 阶含 $(N+1)^2$ 通道（3OA = 16 ch，4OA = 25 ch）。
  - 与 `ISO/IEC 23008-3:2022`（MPEG-H，无 Condon-Shortley 相位 $(-1)^m$ 的 **N3D**）或外部 SOFA SH 系数交互时，必须在边界执行精确换算：
    $$c_{nm}^{\text{N3D}} = \sqrt{2n+1}\,c_{nm}^{\text{SN3D}}, \qquad c_{nm}^{\text{SN3D}} = \frac{1}{\sqrt{2n+1}}\,c_{nm}^{\text{N3D}}$$

### 3.2 Path A：离散前景对象直通路径（Direct Foreground Object Path）

#### 1) Top-K 动态优先级调度器（零爆音平滑迁移）
- 为在 160 个动态对象爆发时锁死确定性 CPU 上限，设置可配置直通槽位上限 $K$（默认 **`K = 24`–`32`**，按 CPU 档位可调 `16..48`）。
- 每个 10 ms 块按综合显著度对活跃对象评分排序：
  $$S_i = w_E \cdot \text{RMS}_i^{\text{dB}} + w_T \cdot \text{Flux}_i + w_D \cdot \frac{1}{\max(r_i, 0.2)} + w_F \cdot \max(0, \cos\phi_i) + w_H \cdot \mathbb{I}[\text{active\_in\_PathA}]$$
  其中瞬态通量 $\text{Flux}_i$、近场权重 $1/r_i$（$r_i < 1.0\text{ m}$ 强制高优先以保留近场 DVF）与正前方对白权重 $\cos\phi_i$ 优先占据 Path A，滞回偏置 $w_H$（+3 dB 等效滞回与 ≥50 ms 最小驻留时间）防止边界对象抖动。
- **平滑溢出迁移**：排名 $>K$ 的远场/背景对象在 20 ms（960 采样）余弦窗内从 Path A 平滑淡出，同时等能量淡入 Path B（AmbiX HOA 总线），确保零点击/零响度跳变。

#### 2) 最小相位 DTF 分解（`HRTF / CTF` 正交去染色）与离线 SUpDEq/MC-TA 上采样
- **严格弥散场均衡（DFEQ）**：加载任何 `.sofa` 时，在控制/离线线程计算球面积分公共传递函数（Common Transfer Function, CTF）：
  $$|\text{CTF}(\omega)|^2 = \frac{1}{4\pi}\oint_{S^2} \frac{|H_L(\Omega,\omega)|^2 + |H_R(\Omega,\omega)|^2}{2}\,d\Omega$$
  并分解为纯方向传递函数 **`DTF(Ω, ω) = HRTF(Ω, ω) / CTF_min(ω)`**，确保 `2–4 kHz` 耳道共振峰不与目标耳机自身调音发生二次叠加染色（`ID=14`, `ID=12`）。
- **最小相位 + 纯延迟解耦（Kulkarni et al. 1999; 3DTI）**：将每方向每耳 HRIR 通过 **`FFT ≥ 8× 窗长` 的 Hilbert 同态倒谱分解** 拆分为最小相位核与纯传播时延：
  $$H(\Omega, \omega) \approx H_{\min}(\Omega, \omega)\,e^{-j\omega\tau(\Omega)}$$
  去除 $\tau(\Omega)$ 后再做方向插值，**彻底杜绝运动声源插值产生的相位抵消与高频梳状滤波**。
- **离线稀疏上采样与开放网格正则化**：
  - 对方向数 $< 400$ 的稀疏 `.sofa`（或缺失底部圆锥 $\text{el} < -30^\circ$ 的开放网格），加载期执行 **SUpDEq** 刚球传递函数（STF）方向谱除上采样（Pörschmann et al., 2019）叠加 **MC-TA** 对侧耳高频幅度校正（Arend et al., 2023），并遵循 Zotkin 等（`ID=37`, Sec. 3–5）施加 **Tikhonov（L-curve $\lambda$）或 TSVD（保留 ~90% 奇异模态）正则化** 防止底部圆锥条件数爆炸（`cond(Y)` 可达 `1.66 × 10^5`）。
  - 运行时采用构建于上采样密集球面三角网格（Delaunay / 测地网格）的 **球面重心插值（Barycentric Interpolation）**，仅混合最近 3 个顶点的最小相位 DTF 系数。

#### 3) 连续头宽可调纯 ITD + 分数延迟线（精度 `< 20 µs` 下探至 `31.5 Hz`）
- **连续头围/头宽可缩放 ITD**：基于 Kuhn（1977）频变球头衍射模型与 Aaronson & Hartmann（2014）6 分区修正，以用户有效头半径 $a$（默认 `0.0875 m`，支持 `0.072–0.105 m` 连续滑块缩放）缩放 `.sofa` 提取的基准 ITD：
  $$\tau_{\text{ITD}}(\phi,\theta_{\text{el}}; a) = \frac{a}{a_0}\,\tau_{\text{sofa}}(\phi,\theta_{\text{el}}) \quad \text{或解析修正}\quad \tau_{\text{low}}(\phi) \approx \frac{3a}{c}\sin\phi,\;\; \tau_{\text{high}}(\phi) \approx \frac{a}{c}(\phi + \sin\phi)$$
- **高精度无咔哒分数延迟滤波（Laakso et al., 1996）**：采用 **3 阶或 4 阶 Thiran 全通分数延迟滤波器**（相位响应全频平坦、零高频滚降、适合连续滑动延迟）或 Farrow 架构 Lagrange FIR，在每块或每 64 采样（1.33 ms）子块线性斜坡更新延迟值，确保 **`31.5–1500 Hz` 精细结构 ITD 误差严格 `< 20 µs`**（远低于 `ID=187` 实测 `31.5 Hz` 粉噪 `MAITD = 60 µs` 阈值），**严禁任何 120–200 Hz 以下单声道合并**。

#### 4) 近场物理补偿（`d < 1.0 m`：Spagnol 2017 低阶参数化 DVF Biquad）
- 遵循 Brungart & Rabinowitz（1999）与 Kan, Jin & van Schaik（2009）物理规律：当对象距离 $r < 1.0\text{ m}$ 时，侧向声源的宽带及低频 ILD 显著剧增，而 ITD 几乎对距离不敏感。
- 在直通路径末尾按对象实时距离 $r$ 与同/对侧方位夹角 $\alpha$ 动态激活 **Spagnol, Tavazzi & Avanzini（2017, *Appl. Acoust.*）一阶/二阶参数化距离变化函数（DVF）Biquad**（对同侧耳提供距离相关的低频/宽带提升，对侧耳提供头影增强，平滑过渡于 $r = 1.0\text{ m}$ 处退化为单位直通，并在极近距离 $r < 0.15\text{ m}$ 施加柔和距离限幅防止贴脸爆音与耳压疲劳）。

### 3.3 Path B：床层 + 溢出对象 HOA 总线与纯 Rust MagLS / BiMagLS 解码

#### 1) 固定算力天花板的 AmbiX 混合总线
- **输入汇聚**：所有静态床声道（`7.1.4` 12ch 或原生 `8.1.4.4` 17ch 去除 LFE 后 16ch，避免提前压平高度与底部声道）+ Path A 溢出远场对象 + 可选 `upmixed_bed`，按实球谐基函数 $Y_n^m(\theta,\phi)$（ACN/SN3D）实时编码至 **3OA（16ch，默认低载）或 4OA（25ch，高保真档）** AmbiX 总线。
- **低成本球谐域 3DoF 旋转**：头姿变化直接作用于共享 HOA 总线，利用球谐各阶数 $n$ 的块对角正交旋转矩阵 $\mathbf{R}^{(n)}(q) \in \mathbb{R}^{(2n+1)\times(2n+1)}$ 独立旋转（`ID=23` p. 30），仅需 $O(\sum_{n=0}^N (2n+1)^2)$ 次乘加，无需重编码全部床声道。

#### 2) 纯 Rust MagLS / BiMagLS + 漫射场协方差约束解码器
- **为什么必须 MagLS/BiMagLS**：经典复数 LS 解码在空间混叠截止频率 $f_{\text{alias}} = \frac{Nc}{2\pi R} \approx N \times 624\text{ Hz}$（3OA 仅 `1872 Hz`，4OA 为 `2496 Hz`）以上发生剧烈高频滚降与空间坍缩。
- **离线预计算解码矩阵（控制线程完成，音频线程仅跑实数 UPOLS 卷积）**：
  - **MagLS（Schörkhuber, Zaunschirm & Höldrich, 2018）**：在 $f \le f_c$（$f_c \approx f_{\text{alias}}$，如 3OA 取 `1.8–2.2 kHz`）保持复数最小二乘以精确保真低频 ITD/IPD；在 $f > f_c$ 仅最小化幅度谱误差，并沿频点递推平滑相位（取前一频点重构相位作为当前目标相位）：
    $$\min_{\mathbf{d}(\omega)} \left\| \mathbf{Y}\,\mathbf{d}(\omega) - |\mathbf{h}(\omega)| \odot e^{j\angle(\mathbf{Y}\mathbf{d}(\omega-\Delta\omega))} \right\|_2^2$$
  - **漫射场协方差约束（Zaunschirm et al., 2018）**：在高频施加漫射场目标协方差矩阵 $\mathbf{C}_{\text{target}}(\omega)$ 约束，同时修复高频弥散场能量滚降与自然双耳相干度 $\mathrm{IC}(\omega)$。
  - **BiMagLS 进阶选项（Engel, Goodman & Picinali, 2022; Ben-Hur et al., 2021）**：对已知几何位置的虚拟扬声器床层，离线阶段在双耳偏心坐标（移除每耳相对头心的平面波时延因子 $e^{\mp j k a \cos\alpha_{\text{ear}}}$）构造双边耳对齐球谐表示并联合 MagLS 求解，在低阶 3OA/4OA 下进一步压缩宽带 ITD 与高频 ILD 残差。
  - **实数 FFT 零延迟卷积**：采用 `realfft 3.5.1`（基于 Merula 既有 `rustfft 6.4.1`，较 C2C 提速 ~2×）对 $(N+1)^2 \times 2$ 组预计算解码 FIR 执行零延迟分块卷积（Partition 0 时域直算，Partition 1..P 频域半谱 MAC）。

#### 3) 严格非空间化 LFE 独立旁路
- 严格遵循 `ISO/IEC 23008-3:2022` Clause 13.2.3.2 & `AudioObjectType_LowFrequency` 规范：**独立 `.1` LFE 轨道绝不进入 Path A HRIR、Path B HOA 编码或 Path C 方向早期反射**，也不受头部旋转影响；经可配置直通低频增益（默认 0 dB / 可按标准 +10 dB LFE 校准补偿，含可选 120 Hz LPF 保护）等幅直通叠加至 L/R 输出，并在 `BS.1770-5` 响度计中严格赋予 `G_LFE = 0`。

### 3.4 Path C：三轨解耦外化与动态房间引擎（Externalization, RDE Alignment & Modes 1/3）

#### 1) 三轨物理拆解（破除 IHL 与房间发散效应 RDE）
借鉴 `Best et al. (2020)`、`Catic et al. (2015)`、`Hassager et al. (2016)`、`Neidhardt et al. (2022)` 与 `OBR (arXiv:2612.06005v1)` 的定量结论，Merula 将房间声场严格拆分为三条可独立控比与审校的轨道：
- **轨 1 — 直达声保护与球面方向 DRR 控制**：
  - 严禁对直达声 HRIR 做超过 `1 ERB` 的频谱平滑（保护同侧耳外化关键谱细节，`Hassager 2016`）；
  - 引入半高斯球面方向衰减窗（`arXiv:2612.06005v1` Eq. 2）动态衰减正前方声源进入早期反射/混响的发送量，保护中置对白与主唱干声清晰度，同时保留侧后方声源的强烈外化包络：
    $$a(\theta_{\text{deg}}) = d_{\max}\left[\left(1 - \exp\!\left(-\frac{\theta_{\text{deg}}^2}{2\sigma_{\text{deg}}^2}\right)\right) - 1\right]$$
    （默认提供两档经实证验证的平衡 DRR 目标基准：紧密控制室 `~12–14 dB` / 影院沉浸厅 `~9–10 dB`，并暴露 dsoniq Realphones 式连续 **`Room Depth`（空间深度）** 滑块）。
- **轨 2 — 对象驱动一阶物理 SDN 早期镜面反射（`0–50 ms`）**：
  - 采用 **Scattering Delay Network（SDN，De Sena et al., 2015, `arXiv:1502.05751`）** 的 6 墙面鞋盒声学节点模型，由真实房间几何尺寸 $(L_x, L_y, L_z)$、听者坐标、频变墙面吸声滤波器（1 阶低通/搁架 IIR）直接参数化。
  - **关键外化保证**：6 面墙体一阶反射点按各自真实的 3D 入射方向（经头部四元数旋转后）注入双耳渲染，产生物理精确的 **非同相（non-diotic）短时 ILD 与 IC 波动**——彻底破解 0° 正前方声源的头中定位塌陷（`Catic 2015`）；算力比高阶 ISM 低 1–2 个数量级；并确保早期镜面反射严格位于哈斯优先融合窗与小房间感知混合时间（`30–60 ms`，`Neidhardt 2022`；`ID=12` pp. 185–187）之内。
- **轨 3 — 无染色微型 FDN / DVN 晚期漫射尾音（`> 30–50 ms`）**：
  - 在感知混合时间 $t_m \in [30, 50]\text{ ms}$ 处平滑交接至全局共享晚期混响总线（算力与对象数量彻底无关，恒定 $O(1)$）：
    - **默认引擎**：**4–8 延迟线可微预优化无染色 FDN**（Dal Santo et al., 2025, `arXiv:2402.11216`：离线预优化正交/吸收反馈矩阵与输入/输出增益，彻底消除传统微型 FDN 的金属梳状染色），末端经双耳去相关矩阵（遵循 `ISO/IEC 23008-3` Annex J/K：$\delta_{\min}\ge 5\text{ ms}$ 且瞬态预分离不涂抹）严格约束耳间相干度符合自然 3D 扩散场理论曲线：
      $$\mathrm{IC}_{\text{target}}(f) \approx \mathrm{sinc}\!\left(\frac{2\pi f d_{\text{ear}}}{c}\right) = \frac{\sin(2\pi f d_{\text{ear}}/c)}{2\pi f d_{\text{ear}}/c}$$
    - **进阶非指数衰变模式**：可选 **Dark Velvet Noise（DVN）** 稀疏脉冲路由混响（Fagerström et al., 2024, `arXiv:2403.20090`），用于精准拟合复杂耦合房间实测的非指数 EDC 衰变（平均 $T_{60}$ 误差 ~4%）。

#### 2) 真实房间 RDE 对齐与模式 3（Impulcifer / SOFA 2.1 BRIR）
- **消除房间发散效应（RDE）**：提供“我的真实听音室”极简校准向导——用户输入当前书房/工作室长宽高与软装吸声预设（或导入 Merula 单麦拍手/扫频测得的 $T_{60}$ 与早反射包络），引擎自动锁定 SDN 尺寸、墙面吸声与混合时间 $t_m$，使虚拟声学空间与大脑视觉/记忆预期一致（`Werner 2016`, `Klein 2017`）。
- **模式 3（实测 BRIR 控制室）**：
  - 原生直读 **Impulcifer 32-bit 多通道 BRIR WAV**（含内置 `crop_heads` 按 `-50 dB` 起始取 **`min`** 保护最早 ITD、可选 `--decay` RT60 尾部平滑裁剪与左右能量平衡）及 **AES69-2022 SOFA 2.1 `SingleRoomMIMOSRIR`**（含 `Data.Delay`、`ListenerView`/`ListenerUp` 完整校验，突破 `libmysofa` 仅认 AES69-2015 `SimpleFreeFieldHRIR` 的断层）。
  - 卷积器借鉴 `ISO/IEC 23008-3` Annex H 与 `fft-convolver 0.4.0` 的 **零延迟两阶段 NUPOLS**（短直达早反射段 Partition = 256 零延迟直算，长晚混响尾部 Partition = 2048/4096 降载），兼顾 2.67 ms 极低延迟与长 BRIR 极低 CPU。

#### 3) 模式 1（CanOpener 级零染色 Reference Crossfeed）
- 面向传统立体声或需要绝对无染色检验的混音/母带工作流：禁用 Path C 房间反射与耳廓着色，采用精确全通/一阶最小相位交越网络模拟自由场双音箱（默认 `±30°`）低频自然串音与高频头影衰减（提供 `Neutral Studio` / `BS2B Default (700 Hz, 50)` / `BS2B JMeier (650 Hz, 95)` 三档可调预设 + 连续 `Angle`/`Amount` 旋钮），保证全频单声道叠加平坦度 `±0.25 dB` 内、零房间梳状滤波、并与模式 2/3 实时等响度对齐。

---

## 4. 正交个性化、分层 HpTF 校准台与 400 Hz 低延迟头追总线

### 4.1 科学务实的 HRTF 个性化管线（彻底抛弃 KEMAR 默认与伪摄影测量）
基于 §3 2026 双盲 VR 实证（KEMAR 仰角 $r=0.039$、消费级 72 张照片摄影测量 BEM $r \to 0$，均惨败于随机真人 HRTF $r=0.325$），Merula 采用**三层务实且 100% Apache-2.0 合规的个性化体系**：
1. **默认内置与合法扩展多真人池**：
   - 随安装包默认内置 **SADIE II (`v2-2`, Apache-2.0)**：包含 `H3–H20` 18 名真人 + `D1 KU100`（8802 点），**默认初始档位选定经感知聚类代表性最高的真人主体而非 KEMAR**。
   - 应用内提供一键按需下载管理器，支持 **HUTUBS（CC BY 4.0，96 主体）**、**IRCAM LISTEN / BiLi（CC BY 4.0）** 及可选外部链接 **CIPIC**（自动署名；**硬代码拦截禁止打包 SONICOM 未仲裁冲突库、CC-BY-SA ARI 及 CC-BY-NC-SA FABIAN**）。
2. **2 分钟贝叶斯成对比较（A/B）感知选耳向导**：
   - 借鉴 Yamamoto & Igarashi（2017）与 Pelzer et al.（2020），利用用户输入的头宽/耳高粗先验，在宽带粉噪/脉冲/真实 3D 轨迹（前后水平 + 中矢面仰角弧线）上执行 8–12 轮自适应 A/B 盲听淘汰，同步允许连续微调头宽 ITD 缩放，2–3 分钟内从多真人库收敛到显著优于通用假头的个体匹配 HRTF。
3. **开放 AES69-2022 `.sofa` 一等公民导入 + 可选离线 SPARO 稀疏上采样**：
   - 直接加载用户自有 **Genelec Aural ID（`.sofa`）**、**APL Virtuoso pHRTF（`.sofa`）**、高校实测或高精结构光 Mesh2HRTF 导出的 `.sofa`（支持 `SimpleFreeFieldHRIR` / `SimpleFreeFieldSOS` / `SingleRoomMIMOSRIR`）。
   - 对仅含 3–19 个测量点的稀疏自测 `.sofa`，提供**可选外部/离线插件模式**在加载期一次性调用 ONNX **SPARO 类神经算子**（Krishnan et al., 2026, `arXiv:2610.20400v1`）重建 793+ 方向并烘焙为静态最小相位 DTF 查找表缓存于磁盘——**严禁任何神经网络代码进入实时音频线程**。

### 4.2 抗佩戴方差的分层 HpTF 耳机校准台（正交解耦、严格零 Pre-Echo）
所有耳机频响补偿均运行在 `Backend::Binaural` 下游的 Croksor 既有 2 通道 **`output_processing::Processor`** 中，与 HRTF 内部 `DTF = HRTF/CTF` 严格正交解耦：
- **L0 级（零硬件开箱校准）**：
  - 直接复用并增强前端 `configuration-model.js:219` 已有的 AutoEq / REW 参数化 EQ 导入器，内置 **AutoEq（MIT）防过校正安全护栏**：单带正增益严格封顶 **`≤ +6.0 dB`**（防 Acustica Sienna 警告的单元低频冲程失真）、`6–10 kHz` 以上强制 **`2.0 oct` 高频平滑**（避开 `10–15 dB` 佩戴方差陷阱）、严格最小相位 SoA Biquad；
  - 内置 **`B&K 5128`（ITU-T Type 4.3）↔ `GRAS 45CA-10`（Type 3.3）** 测具声阻抗等效转换表（`ID=14`, `ID=18`）；
  - 暴露基于 `ID=14`（Olive 2024）两类人群偏好的 **低架（`125 Hz`）与高架（`2.5 kHz`）连续倾斜微调**（一键在 `Harman 2019` 与 `DFMod` [`+6.4 dB @125 Hz, -1.4 dB @2.5 kHz`] 间连续过渡）+ dsoniq Realphones 式 **`Correction Amount`（0–100%）全局强度滑块**；
  - 复用 `TestSignalGenerator` 提供 **1–8 kHz 窄带扫频耳道共振峰消除与左右耳响度平衡自校向导**。
- **L1 级（廉价入耳麦 / 双耳麦 5 次摘戴个人 HpTF 实测）**：
  - 利用 Merula 既有 WASAPI 同步放录能力引导用户**重复摘戴耳机 5 次**录制个人左右耳 HpIR；
  - 离线 DSP 严格按 **Masiero & Fels（2011）+ Lindau & Brinkmann（2012）+ Olive & Clark（2025, `ID=18`）+ `DRC`（`ID=5`）** 流水线综合逆滤波器：
    1. 计算 5 次复测幅度谱的均值 $\mu(f)$ 与标准差 $\sigma(f)$，构造防尖峰过补偿的 **上包络目标曲线 $M_{\text{env}}(f) = \mu(f) + k\sigma(f)$**（默认 $k \in [0.5, 1.0]$）；
    2. 施加 **`1/2` 倍频程分数倍频程平滑**（`ID=18`）与频变高频搁架正则化（Gómez Bolaños et al., 2016，正则化参数 $\beta(f)$ 在 `>8 kHz` 平滑抬升）；
    3. 对逆幅度响应执行 **`FFT ≥ 8× 窗长` 的 Hilbert 同态最小相位分解**（`ID=5`, p. 29）+ 陷波最大提升限幅（`≤ +6 dB`），输出严格因果、**绝对零 pre-echo** 的最小相位逆 FIR；
    4. 直接热装载进 Croksor 既有 2 通道零延迟 UPOLS **`ConvolverBank`**（`modules/croksor/src/dsp/convolution.rs`，高达 `65,536 taps/ch`，同时解除 `configuration.js:2116` 的 `outputBackend !== 'wasapi'` 限制，令 WASAPI 独占与 ASIO 2ch 共享完整 FIR 校准能力）。

### 4.3 锁自由 400 Hz 头部追踪总线与 OS 双重空间化自检
- **无锁原子头姿槽位（`AtomicHeadPoseSlot`）**：
  - 独立低优先级 I/O 线程负责串口/MIDI/UDP/OSC 读取，采用 **SeqLock 或双缓冲 `AtomicU64` 打包四元数 + 单调 QPC 时间戳 + 角速度 $\boldsymbol{\omega}$** 写入共享槽位；音频渲染线程每块（及子块插值点）仅做零锁原子加载，绝不等待 I/O 或互斥锁。
- **四级传输协议优先级**：
  1. **一线（极低抖动首选）**：免驱 **USB-CDC COBS/CRC 四元数流（~400 Hz，兼容 `mpollow/CCTrack` BNO085）** 与 **14-bit Class-Compliant USB-MIDI（`notam02/Teensy-Head-Tracker`）**；
  2. **二线（专业工作室生态）**：**Supperware Bridgehead OSC**（64-bit Windows）与标准 **ADM-OSC / Head-Tracker OSC**；
  3. **三线（社区通用兼容）**：**OpenTrack UDP（`127.0.0.1:4242`）**（提示用户优先直连 USB-IMU 以规避 OpenTrack 桥接抖动，参见 `bno08x_hatire_headtracker` 讨论 #2100）；
  4. **四线（无硬件兜底 & 实验项）**：独立外部进程 **MediaPipe Face Landmarker** 摄像头 4×4 变换矩阵（绝不在音频进程内跑视觉推理）；实验性兼容 AirPods（需用户自装第三方 MagicAAP 内核驱动，通过 UDP/OSC 转发，UI 显式标注固件限制）。
- **四元数预测、球面线性插值（Slerp）与零漂移回中**：
  - 按当前音频输出缓冲延迟 $\Delta t_{\text{out}}$（如 WASAPI 独占 `2.67–10 ms`）对角速度做轻度阻尼前瞻预测（$\hat{q}(t+\Delta t) = q(t)\otimes\exp(\frac{1}{2}\gamma\boldsymbol{\omega}\Delta t)$，预测上限硬锁 `≤ 15 ms` 防过冲眩晕），子块内以 **Slerp** 平滑插值，支持快捷键一键回中与缓慢自动漂移归零（可选开关，防长时偏航）。
- **OS 双重空间化（Double Spatialization）自动探测警报**：
  - 启动及切设备时主动查询目标 Windows 播放端点的 `ISpatialAudioClient` / 端点音频增强状态，一旦检测到下游物理耳机端点已开启 **Windows Sonic、Dolby Atmos for Headphones、DTS Headphone:X 或第三方虚拟环绕 APO**，立即在 Web Portal 与 FSA 托盘弹出高优先级冲突警报并指引一键切至 **WASAPI 独占直通**，从根源杜绝双重 HRTF 劣化。

---

## 5. 实时线程安全、运动到声音延迟预算与零分配铁律

### 5.1 实时线程与内存确定性纪律
1. **音频回调“四零”铁律**：`BinauralEngine::process_block()` 及下游 `output_processing::Processor::process()` 必须保持 **零堆分配（0 alloc/dealloc）、零互斥锁（0 Mutex/RwLock）、零系统调用/文件/网络 I/O、零 `panic!/unwrap()`**。所有 SOFA 解析、SUpDEq 上采样、MagLS/BiMagLS 矩阵求逆、HpTF Hilbert 最小相位逆滤波、Impulcifer WAV 裁剪与 FFT 预计算 **100% 在控制/工作线程完成**，通过不可变 `Arc<PreparedBank>` 原子指针发布并在音频线程执行 20 ms 交叉淡化切换，旧滤波器退回非音频回收线程释放（复刻 `convolution.rs` 与 `sofar::FilterPublisher` 模式）。
2. **SIMD 与纯实数算子**：全部频域卷积统一基于 `realfft 3.5.1`（复用既有 `rustfft 6.4.1`），关键复数半谱 MAC 与 SoA Biquad 循环采用标量自动向量化或 `pulp`/`wide`（对齐 AVX2+FMA），严格无非有限数（推入端拦截 NaN/Inf、禁用次正规数 flush-to-zero）。
3. **MMCSS 优先级与故障隔离**：沿用 Croksor 既有 `MMCSS "Pro Audio"` 渲染/写入双线程模型；头追 I/O 线程、Observatory 遥测线程（`NSPO`/`NSPT` + 新增 `BinauralMetrics`）与控制配置线程全部通过有界无锁队列/原子槽解耦。

### 5.2 端到端“运动到声音（Motion-to-Sound）”延迟预算（目标 `< 10–20 ms`）

虽然纯 3DoF 头部旋转的感知检测阈值约为 **`~100 ms`**（Werner et al., 2021 援引 Lindau），但存在视觉锚点（屏幕/游戏准星）或 6DoF 平移时阈值会急剧收紧。Merula 以 **`< 15 ms` 典型值 / `< 20 ms` 硬上限** 锁定端到端运动到声音预算（从头部转动物理发生至声波到达耳膜）：

| 链路阶段 | 典型耗时（WASAPI 独占 128f） | 常规耗时（WASAPI 独占 240f / ASIO） | 架构保障措施 |
|---|---|---|---|
| **1. IMU 传感 + USB-CDC 传输（400 Hz）** | `2.5 ms` | `2.5 ms` | 400 Hz BNO085 原生 USB-CDC 直连，跳过 OpenTrack 中间进程 |
| **2. 无锁原子槽读取 + 渲染块调度等待** | `2.0–5.0 ms`（子块 120f/2.5 ms 刷新姿态） | `5.0–10.0 ms`（480f 块内分 4×120f 子块读取最新头姿） | **关键设计**：即使上游 `SceneIngest` 为 480f (10 ms) 周期，头姿也在块内按 120f (2.5 ms) 子块采样 Slerp，削减半数头追等待延迟 |
| **3. 双耳渲染核算法延迟（Path A/B/C）** | **`0.0 ms`** | **`0.0 ms`** | Path A 最小相位+分数延迟；Path B/C Partition 0 时域直算零延迟 UPOLS/NUPOLS |
| **4. 2ch HpTF 校准与真峰值限幅** | `1.0 ms`（48f lookahead） | `1.0 ms`（48f lookahead） | 最小相位 FIR 零群延迟，仅保留 48f (1 ms) 4× 真峰值前瞻 |
| **5. 输出驱动与 DAC 硬件缓冲** | `2.67 ms`（128f @48kHz）+ `~1.0 ms` DAC | `5.0 ms`（240f）+ `~1.0 ms` DAC | 优先 WASAPI 独占或 ASIO 2ch，绕开 Windows 共享混音器重采样 |
| **总运动到声音延迟（不含预测补偿）** | **`~9.2–12.2 ms`** | **`~14.5–19.5 ms`** | 结合 `≤ 8–10 ms` 阻尼角速度预测后，有效感知旋转延迟压缩至 **`< 5–10 ms`** |

---

## 6. `aom-roar` OBR 源码级对比论证：为何 OBR 只能作基线对照而非架构上限

Merula 已在 `modules/croksor/Cargo.toml` 链接了打过 9 份 OLR 补丁的 `aom-roar`（锁定提交 `b3051102`，上游最新 `v1.2.1`），而上游 `aom-roar` 本身带有 `OutputLayout::Binaural`（`ObrImpl`）。下表基于对 `AOMediaCodec/roar` 源码的一手逐文件核验，明确证明为何 Merula 必须建设原生 `Backend::Binaural` 而仅把 `aom-roar` OBR 保留作离线参考基线：

| 工程能力维度 | `aom-roar` `v1.2.1` (`ObrImpl`) 实核现状 | Merula `Backend::Binaural` (`nsp-binaural`) 旗舰架构 | 差距定性 |
|---|---|---|---|
| **离散 3D 对象直通 HRIR** | **❌ 不存在**：`ObrAudioElement` 将全部 `ChannelBased`/`ObjectBased`（每元素 ≤2ch）强行编码至固定 **3OA** 总线（$f_{\text{alias}}=1872\text{ Hz}$） | **✅ Path A Top-K 直通**：最小相位 DTF + 分数延迟 ITD + 球面重心插值，零 HOA 截断混叠，完整利用 Merula 160 动态对象 | **代差级优势** |
| **SOFA 2.1 加载与个体 HRTF** | **❌ 零支持**：仅内置 3 组静态 48 kHz KU100 Rice 压缩滤镜（`Ambient`/`Direct`/`Reverberant`） | **✅ 完整 AES69-2022 SOFA 2.1**：SADIE II (Apache-2.0) 真人默认 + HUTUBS 扩展 + 2 分钟感知 A/B + Aural ID/APL `.sofa` + 离线 SUpDEq/SPARO | **决定性优势** |
| **动态外化与实房 RDE 对齐** | **❌ 无动态房间**：仅静态烘焙的 3 档房间轮廓，无房间尺寸/吸声对齐、无 Impulcifer 实测 BRIR 导入 | **✅ Path C 三轨 + 模式 3**：1 阶物理 SDN + 4–8 线无染色 FDN/DVN + 实房 RDE 对齐 + Impulcifer/`SingleRoomMIMOSRIR` + CanOpener 级纯 Crossfeed | **决定性优势** |
| **近场声学（`< 1 m`）** | **❌ 无 DVF / NFC-HOA**：仅在 `distance < 0.1` 调用 `apply_within_head_damping_to_target` 向全向坍缩 | **✅ Spagnol (2017) 参数化 DVF Biquad**：精确合成 `< 1 m` 低频/宽带 ILD 剧增且保持 ITD 稳健 | **物理保真优势** |
| **抗佩戴方差 HpTF 耳机校准** | **❌ 空白**：无耳机均衡接口 | **✅ 分层 L0/L1 HpTF 校准台**：AutoEq MIT / 5128↔45CA / `DFMod`-Harman / 5 次摘戴 $\mu+k\sigma$ 最小相位零 pre-echo 逆 FIR | **决定性优势** |
| **头部追踪与自由度** | 仅 3DoF 四元数 `AmbisonicRotator`；无原生硬件驱动总线、无预测、无 6DoF | 400 Hz USB-CDC/MIDI + OSC/OpenTrack 无锁原子总线 + 子块 Slerp/阻尼预测 + 6DoF 世界坐标变换 | **低延迟体验优势** |
| **架构角色定位** | **离线自动化回归测试基线**（用于对照 3OA 渲染的频谱熵 SE、IC 与响度基线） | **Merula 生产级旗舰双耳引擎** | 清晰分工、零重复造轮子 |

---

## 7. 自动化 CI 客观验收门控与主观感知评测协议

### 7.1 自动化 CI 静默离线测试门控（`cargo test` / `-Suite Binaural`，严禁播放至物理音频设备）
所有测试均以纯内存确定性波形向量静默执行，并纳入 `tools/ci/Test-Candidate.ps1 -Suite Binaural`：

| 门控编号 | 测试项 | 激励与方法 | 硬性通过阈值（依据） |
|---|---|---|---|
| **G1** | 坐标、归一化与旋转不变量 | `ACN/SN3D <-> N3D` 往返转换；正前/正左/正顶/正下坐标映射；`z-x-y` 3DoF 旋转与正交性 | 浮点往返误差 `< 1e-6`；零左右/仰角符号翻转（`ID=27` Annex F/I） |
| **G2** | 逐列交错带符号脉冲校验 | 对每个活跃对象、床通道与 HOA 阶通道注入带符号错位脉冲（staggered signed impulses），对比零延迟分块卷积与直接参考 FIR | 比特级误差 **`< -110 dB`**；零 NaN / Inf / DC 偏移；离散 LFE 空间路径与反射串扰严格 **`= 0`（`-∞ dB`）**（`ID=27` Table H.2） |
| **G3** | 宽带与超低频精细结构 ITD 精度 | `31.5 Hz, 40 Hz, 50 Hz, 63 Hz, 100 Hz, 250 Hz, 500 Hz, 1000 Hz, 1500 Hz` 正弦与 1-oct 粉噪扫方位角 | 全频段至 **`31.5 Hz`** ITD 误差 **`< 20 µs`**（显著严于 `ID=187` 粉噪 `50–60 µs` 阈值）；验证 `< 200 Hz` 零单声道塌陷 |
| **G4** | 运动扫掠零梳状滤波与零拉链噪声 | 动态对象沿水平 360° 与中矢面 `-45°..+90°` 连续移动 + 模拟 400 Hz 头转，扫频分析短时高频谱与差分导数 | 移动过程中高频（`2–16 kHz`）无插值相位抵消深谷（较静态邻居最大额外陷波 `< 1.5 dB`）；无块边界阶跃点击 |
| **G5** | DFEQ 防二次染色与 HpTF 零前振铃 | 球面等权弥散场平均响应检查；向 L1 逆 FIR 注入 Dirac 脉冲检查主峰之前采样 | `2–4 kHz` 弥散场平坦度偏差 **`≤ ±1.5 dB`**；最小相位逆 FIR 主峰前能量严格 **`< -100 dB`**（绝对零 pre-echo，`ID=5`） |
| **G6** | 晚混响扩散相干度与 EDC 连续性 | 分析 Path C 晚期尾音的频变双耳相干度 $\mathrm{IC}(f)$ 与跨越混合时间 $t_m$ 的 Schroeder 能量衰变曲线（EDC） | `500 Hz–8 kHz` 贴合 $\mathrm{sinc}(2\pi f d_{\text{ear}}/c)$；跨越 $t_m$ 处 EDC 单调平滑无台阶跳变 |
| **G7** | 三模式等响度与真峰值红线 | 对 `ReferenceCrossfeed` / `DynamicHybridSpatial` / `MeasuredControlRoomBrir` 注入粉噪/节目样本测 `ITU-R BS.1770-5` 与 4× 过采样真峰值 | 模式间集成响度差 **`≤ ±0.5 LU`**（LFE 权重 0）；输出 4× 真峰值严格 **`≤ -1.0 dBTP`** |
| **G8** | 实时线程零分配/零锁消毒 | 在自定义全局计数分配器（counting allocator）与目标 `rtsan` 守卫下连续渲染 1,000 块（含热切模式、头姿更新、对象增删） | 音频回调内 **`alloc_count == 0`、`dealloc_count == 0`、`lock_wait == 0`** |
| **G9** | Binaspect 级客观空间退化回归 | 生成 `ITD/ILD` 时间-方位角直方图（`arXiv:2510.25714`）与 `Spectral Entropy (SE)`（`arXiv:2612.06005`）并与基线（含 `aom-roar` OBR 3OA）对比 | 前景对象方位角定位峰宽显著优于 3OA 基线，SE 偏移落入受控回归区间 |

### 7.2 主观盲听评测协议（Perceptual BS.1116 / MUSHRA Gate）
在重大算法版本里程碑（Phase 1/2/3 发布前）执行标准化受控盲听：
1. **细微损伤检出（`ITU-R BS.1116-3`）**：面向插值伪影、零延迟 NUPOLS 透明性、MagLS/BiMagLS 对比高阶无损参考及最小相位 HpTF 染色检测；采用双盲三刺激隐藏参考。
2. **多系统与三模式横评（`ITU-R BS.1534-3 / MUSHRA`）**：对照 Merula 模式 1/2/3、`aom-roar` OBR 3OA 及无渲染直通锚点（隐藏参考 + `3.5 kHz`/`7 kHz` 低通锚点），所有刺激严格按 **`ITU-R BS.1770-5` 对齐响度**（参考重放声压级校准如 `78 dB(B)`）。
3. **显式维度打分与统计检验**：严禁使用笼统的“沉浸感”评分，必须按独立声学维度打分——**定位清晰度 / 前后与仰角反转率（Localization Blur & Reversals）**、**听觉外化度（Externalization）**、**表观声源宽度（ASW）与聆听包围感（LEV）**、**音色自然度/无染色（Timbral Balance / Coloration）**；统计检验先执行 Shapiro-Wilk 正态性检验，再执行非参数 **Friedman + Nemenyi 事后检验** 与重复测量 **ANOVA**（`ID=14`, `ID=18`）。

---

## 8. 路线图与仓库工程约束

1. **阶段演进顺序**：
   - **Phase 0（地基脚手架）**：拆分 `SceneIngest`，落地 `modules/binaural-renderer` 骨架与 `Backend::Binaural`，解锁 2ch `outputProcessing`/UPOLS 贯通 WASAPI 独占与 ASIO 2ch，交付全套 G1–G8 静默离线 CI 回归夹具（详参 [`FOUNDATION-HANDOFF.md`](./FOUNDATION-HANDOFF.md)）。
   - **Phase 1（精准定位核 — 对应 Stitch Loop 1 `zpm0_WtiI6Y`）**：完备 Path A（最小相位 DTF + 连续头宽分数延迟 ITD + Spagnol DVF + SUpDEq/MC-TA）+ Path B（3OA/4OA MagLS/BiMagLS + 协方差约束）+ AES69-2022 SOFA 2.1 + SADIE II 默认集。
   - **Phase 2（外化与头追 — 对应 Stitch Loop 2 `HqZTNO6vfrA`）**：完备三模式等响度 A/B、Path C（1 阶 SDN + 4–8 线 FDN/DVN + RDE 对齐 + Impulcifer BRIR）、400 Hz 锁自由头追总线与双重空间化探测。
   - **Phase 3（个性化、HpTF 与 Observatory — 对应 Stitch Loop 3 `RKawVBD_8hk`）**：2 分钟感知 A/B 选耳向导、L0/L1 HpTF 校准台、Observatory WebGL2 3D 头姿与 Binaspect 实时诊断面板。
   - **跨层阶段门禁（对应 Stitch Loop 4 `IVUmqCctgM0`）**：Phase 0–3 每阶段核验领域 Loop 的交接证据、兼容性、manifest、许可与静默离线测试。前一阶段 `BLOCKED` 时暂停依赖该阶段的功能建议。
2. **仓库强制门禁**：
   - 任何新增或修改并纳入 Git 跟踪的文件（含本目录文档在 `git add` 后）必须按 `AGENTS.md` 更新 `docs/core-source-manifest.json` 的 LF 归一化 SHA-256 哈希，并通过 `python tools/ci/Verify-Candidate.py`、`python tools/Check-MarkdownEncoding.py .` 及 `./tools/ci/Lint-Windows.ps1`。
   - 任何时刻严禁向 `modules/binaural-renderer` 引入 GPL/EUPL/NC/SA 污染依赖或未仲裁数据集。
