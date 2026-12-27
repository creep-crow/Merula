# Merula 双耳空间音频引擎架构与验收规格

本规格适用于 `creep-crow/Merula` 的 Windows x64 双耳路径。它把[审计与升级方案](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md) §4.1–4.5 的目标和 §6 的限制落实到原有模块。审计中的 `BLOCKED` 对应 `2576ba1` 和当时的工作区。**当前版本能做什么、测过什么，见[验证记录](./VALIDATION.md)**。本文的阈值、预算、方案和实验设计均为验收要求。

- [研究报告](./RESEARCH-REPORT.md)保存文献、许可线索和最初设计依据。[上游三分支全栈审计](./UPSTREAM-3BRANCH-AUDIT.md)记录对 `BestGreed/Native_Spatial_pipe`（`alpha-dev`/`OBR`/`codex/experimental-hoa-object-ingress`）的逐层优劣研判、分期借鉴与避坑红线。参数冲突按本文分阶段的规格执行。
- [工程交接](./FOUNDATION-HANDOFF.md)给出接口边界、逐文件分工、T1–T9 和复现命令。[Stitch 指南](./STITCH-LOOP-GUIDE.md)给出每个 Loop 的审核范围。
- §1–2 定义 P0 共用链路，§3.1–3.3 定义 P1 定位，§3.4、§4.3 和 §5.2 定义后续 P2，§4.1–4.2 定义后续 P3。§7–8 定义验收与依赖关系。

## 1. 三种监听模式与响度

### 1.1 用途与接口

系统级监听应保留原始对象位置和床声道身份，监听处理留在播放链。独立 Rust 2024 库 `nsp-binaural` 位于 `modules/binaural-renderer`，以 `Backend::Binaural` 接入 Croksor。三种模式共用场景入口、LFE 旁路和双声道输出处理。用户看到的模式序号从 1 开始，配置和 ABI 的对应关系如下。

| 模式 / 配置 / ABI | 用途 | 交付边界 |
|---|---|---|
| 1 · `crossfeed` · 0 · `ReferenceCrossfeed` | 立体声平衡、瞬态、单声道兼容性 | P0 建立互补 M/S 与极性保护。P2 验证全频和可调参数。房间与 HRTF 均不参与。 |
| 2 · `hybrid` · 1 · `DynamicHybridSpatial` | 游戏、影视、音乐的动态对象和多声道床 | P1 交付直达 Path A、共享 HOA Path B 及交接。P2 引入 Path C 和真实头追。 |
| 3 · `brir` · 2 · `MeasuredControlRoomBrir` | 实测个人房间或控制室 | 审计时 Croksor 可把四通道 `LL/LR/RL/RR` WAV 准备为立体声矩阵，交给 `BinauralEngine::with_room`。缺少已准备的房间时拒绝启用。P1 的 4D 文件读取与 P2 的完整多声道实时渲染分别验收。 |

### 1.2 电平、平滑与尾音

1. P0 以固定参考场景离线标定各模式增益。`equalLoudnessMatch` 使用静态偏移，干声停顿时保留房间尾音。关闭匹配后恢复单位增益。设备音量补偿 `outputProcessing.loudness` 与此开关独立。
2. 模式切换用 **20 ms** 等功率交叉淡化，在 48 kHz 为 960 个采样。归一化进度 $u\in[0,1]$ 对应权重 $\cos(\pi u/2),\sin(\pi u/2)$。稳态仅运行当前引擎。连续改选从当前混合状态平滑过渡，验证相关信号相加时的峰值和不同相位时的凹陷。换模式、换滤波器与 A↔B 换路是三个独立事件，后者的时间见 §3.3。
3. 房间、交叉馈送、头径、LFE 与其他连续参数必须平滑更新。离散 LFE 只加一次。多声道参考响度计对独立 LFE 使用 $G_\mathrm{LFE}=0$，故标定在其回加之前完成。最终立体声真峰覆盖已回加的 LFE、校准、淡化和限幅器。P2 的 BS.1770-5 与 4× 真峰值要求见 G7。
4. 结束时按有效路径冲激长度、延迟线和混响尾长排空。断流时区分单路租约更换与整场重置，避免其他音源被截断。重复启用旧模式不能回放上次的残留状态。

## 2. 端到端链路与 P0 边界

### 2.1 数据流

```text
native-capture → native-receiver ─┐
media-foundation → 空间对象入口 ──┼→ unified / compact → SceneIngest → DecodedBlock → NSPO
pcm-capture → 可选上混 ────────────┘                         │
                                      原始 XYZ、床、独立 LFE、租约与断流
                                                             ↓
        已准备的滤波器、姿态快照 → Backend::Binaural → BinauralEngine
                                      ├─ 1  互补 M/S
                                      ├─ 2  Path A + Path B + 可控 Path C
                                      └─ 3  实测 BRIR
                                         ↓  旁路 LFE 在此汇入
                                平面 L/R → NSPT 与诊断快照
                                         ↓  交错 L/R
                          output_pool::Block → Sink → Processor
                            音量补偿、测试信号、增益、EQ、UPOLS、延迟、限幅
                                         ↓
                              WASAPI 或 ASIO 双声道设备
```

- 空间流保留原始 Windows `[f64; 3]`、负仰角、半径、槽号、代次和增益。实时 PCM 若已加权则使用单位增益。160 个动态对象是标准单路压力场景，compact 单路预算为 64。多路并发容量由入口和预分配槽表决定。操作系统或驱动可提供的对象数另行探测。
- `7.1.4` 的 12 路包含 LFE。`8.1.4.4` 再加四个底部声道和后中置，共 17 路，方向声道为 16 路。`StereoLeft/Right` 单独处理。忽略未知静态位仍须正确推进对应 PCM，保留后续对象。14–16 路 PCM 在支持扩展位置的路径上保留原位，旧扬声器路径继续使用原折叠规则。
- 内部标准周期 48 kHz、480 帧，即 10 ms。P1 要分别验证 44.1/48/96 kHz 资源导入、输出端重采样与真实设备协商。即使资源已转到 48 kHz，也须验证硬件时钟、帧数、尾部和延迟。设备声道布局固定为 `2.0`，场景布局和声卡物理通道选择分别记录。
- 设备处理复用 `output_processing::Processor` 和每声道最长 65,536 taps 的 `ConvolverBank`。允许 WASAPI 与 ASIO 双声道 EQ 和卷积，硬件音量相关响度补偿只在有对应读数的受支持路径开放。双耳与 LSAC 互斥。AoIP 的原有路径保留，双耳管线拒绝挂接 AoIP 输出或路由。

### 2.2 接入、故障隔离与回滚

`Backend::Lsac` 处理笔记本外放所需的扬声器信号。在它之后插入耳机渲染会丢失原始空间对象。双耳后端从 `SceneIngest` 取数据，与 ROAR/OLR、LIRA 和 LSAC 保持既有入口和兼容测试。上游 OBR 仅在 §6 的离线对照中使用。

- P0 的创建、更新、头姿和指标四个双耳 C 操作按各自入参校验指针、结构版本、尺寸和参数，隔离可展开的 panic。空句柄、异常更新和读取竞争均有可识别的失败返回。`catch_unwind` 无法修复非法内存访问或捕获 abort。另有独立的能力查询导出，旧 DLL 缺失时不启用扩展床和联合重载。
- Zig、WebHost、Rust C ABI 和资产加载器分别校验配置。只接受本地允许的 `.sofa` 或 `.wav`，拒绝 UNC、越界路径与重解析点绕行。读取前通过打开的句柄核对最终路径、类型和大小，按 128 MiB 文件上限及解压后维度预算处理。配置页预检不能替代读取端保护。
- 实时应用先验证管线和全部 DSP、卷积、双耳参数，再作为同一版本提交。任何一步失败均保留旧版本，状态文件、读回值和实际输出应一致。结构性改动明确提示重启，直至 P2 对相应资源实现异步切换。
- 有限数也可能溢出。更新历史前拒绝 NaN、Inf、坐标绝对值超过 $10^6$ m、非法增益、非有限或负的 `decay_trim_s`。计量与交叉馈送的递归状态在绝对值小于 $10^{-24}$ 时归零。错误之后的合法块须与未受错误影响的对照一致。
- **P0 平台维护边界（源自[上游三分支审计](./UPSTREAM-3BRANCH-AUDIT.md)）**：① `pcm-capture` 须补齐 Windows 11 `audiodg.exe` (`F531DD3F...`) 与 `Audiosrv.dll` (`B850EA82...`) 的 AppX 配对身份表，同时保持默认 0 dB 输入增益（因 Merula 默认启用真峰值前瞻限幅器，禁止默认硬编码 `-10 dB` AppX 衰减）；② 配置解析与保存须落实未激活后端/禁用模块隔离投影、全层级重复键拒绝、`.number_string` / `raw` 无损数值往返与共享 `.web.lock` 文件锁防覆盖，且必须保留 Merula 既有 `parseConfined()`、`module_guard` 与 v4 原子实时热重载；③ Inferno AoIP 常驻进程须补齐 `startup.lock`/`resident.lock`/`reuseOrRetire` 精确 PID+创建时间交接以及 `preS24Peak`/`clippedSamples`/`first_error`/慢流取证遥测。

## 3. 空间声学和房间

### 3.1 坐标、姿态和归一化

- Windows 右/上/后坐标 $(x,y,z)$ 映射到右/前/上坐标 $(x,-z,y)$，SOFA 前/左/上对应 $(-z,-x,y)$。方位角从正前方起向左为正，仰角向上为正，极角为 $\pi/2-\mathrm{el}$。原点和极点均要有确定的处理。
- 姿态和位移用同一右/前/上世界系，四元数 ABI 顺序为 `[x,y,z,w]`。对有限距离对象先平移再逆旋转，$\mathbf p_h=R(q)^T(\mathbf p_w-\mathbf p_\mathrm{listener})$。床声道视为无穷远方向，只旋转。欧拉角输入按源协议换轴、换单位，内禀 `z-x-y` 的参考变换为 $T_z(\mathrm{yaw})T_x(-\mathrm{pitch})T_y(-\mathrm{roll})$。斜向和复合旋转见 T1。
- 内部 AmbiX 使用实球谐、ACN 顺序 $n(n+1)+m$、SN3D，无 Condon–Shortley 相位。相同方向编码改为 N3D 时逐阶乘 $\sqrt{2n+1}$，反向除以同一因子。对应解码权重反向缩放。G1 同时验证方向、符号、正交性和往返误差。

### 3.2 P1 · SOFA 与 Path A 直达对象

#### 加载期

控制线程以纯 Rust `netcdf-reader 0.13.1` 为目标方案，限制特征、内存和转置开销，替换只能处理部分 3D 文件的旧 `sofar` 读取路径。以锁文件和目标工具链离线构建验证依赖。实际选型、替代实现及差距在验证记录列明。

1. AES69-2022 / SOFA 2.1 范围包括 `SimpleFreeFieldHRIR` 的 `(M,R,N)` 和 `SingleRoomMIMOSRIR` 的 4D 数据。后者 v1.0 约定表为 `(M,R,N,E)`，通用 FIR-E 规格表为 `(M,R,E,N)`。依据约定版本和命名轴区分测量 M、接收器 R、采样 N、发射器 E，禁止按数组长度猜测。验证上限、数据类型、单位、全局属性及压缩块。4D 保留发射器、方向和房间脉冲，不得直接当 3D HRIR 去混响或套 DFEQ。
2. 读取 `ListenerView:Type`、`ListenerUp`、`ListenerPosition`、`SourcePosition:Units` 和 `ReceiverPosition`。处理球面/笛卡尔、度/弧度（兼容单复数及缩写混合）、非零位置、耳序变化及 `ARI SOFA API <= 1.1.0` 历史耳序反转兼容。**严禁复现上游 `tears-adapter` 将 `ListenerUp` 硬编码为笛卡尔坐标的解析缺陷**，须按 AES69 规则尊重 `ListenerUp:Type` 或继承 `ListenerView:Type`。不能确定耳序或基向量退化时报告具体字段。`Data.Delay` 以采样数表示，3D 标准形状为 `I×R`、`M×R`，另兼容 `I×1`、`M×1`；支持负延迟统一因果共移与分数采样延迟（可借鉴 25-tap Blackman-sinc）；4D 按约定识别 `IRI/MRI/MRE` 或 `IRE/MRE`。`Data.SamplingRate` 按 I 或 M 读取。广播及重采样按各轴处理，额外延迟与 IR 中到达时间只合并一次。见[研究报告 §7.4](./RESEARCH-REPORT.md)。
3. 复用 FFT 计划。Path A 用 `rubato` 在加载期进行 44.1/48/96 kHz（并可扩展至 8–192 kHz）转换，同步缩放时延，补偿重采样器引入的共同延迟；Path B 亦可在 WLS/MagLS 投影后仅对有限条 SH-HRIR 通道执行 49-tap Blackman-sinc 重采样（带 `cutoff/ratio` 脉冲增益修正）以压缩控制线程烘焙耗时。用 750 Hz 二阶 Butterworth 低通互相关及 10× 插值的相对 −20 dB 起点估计 TOA/ITD，保留亚采样精度。检查左右镜像、共同延迟和反相直流，禁止向整数截断。
4. 用球面 Voronoi 面积 $w_i$ 积分，$\sum_i w_i=4\pi$。公共幅度平方为 $|C(f)|^2=\sum_i w_i(|H_{Li}|^2+|H_{Ri}|^2)/(8\pi)$。设置谱底后求最小相位 CTF，再用 $D=H/C_\mathrm{min}$ 得到 DTF。去除纯延迟后以至少 8 倍窗长的 FFT 和同态倒谱提取最小相位核，保留独立 ITD。方向均衡与耳机校准分开。
5. 稀疏或缺底部圆锥的方向网格在离线阶段以刚球传递函数做 SUpDEq 预均衡、插值和还原。MCA（MC-TA）比较原始和插值的 ERB 带谱，软限幅后将最小相位对侧耳校正从 $f_A=N_\mathrm{max}c/(2\pi a)$ 上方约 1/3 倍频程内渐入。病态采样用正则化，并报告覆盖空洞、外推范围和对侧耳留出误差。
6. 离线建立球面 Delaunay 三角网格和常数时间查表索引。运行时用包含目标方向的三角形做重心插值，检查凸权重、边界连续、极点与 ±180° 接缝。重合点、球冠缺口和退化三角形需要可复现的处理，不能任取最近三个点跨越空洞。

#### 实时直达与调度

- 头半径 `head_radius_m` 默认 0.0875 m，可调 0.070–0.110 m。SOFA 时延按受试者参考半径缩放，缺少半径须记录假设。Kuhn 低频近似 $3a\sin\phi/c$ 与 Woodworth 高频关系是物理参照，不能用同一个低频公式充当全频真值。空间对象与 HOA 在 120–200 Hz 以下也要保留左右相位。
- 每个输入采样对每个所需的耳延迟只计算一次，移出 FIR tap 循环。左右延迟用共同基准加减 ITD 的一半，保证穿过中线时连续。整数延迟加三阶 Thiran 全通，保证分数支路延迟处于稳定区，更新时保持状态连续。全通只约束稳态幅频响应，群延迟误差另测。用 64–128 tap 最小相位 DTF、对齐的 `[L,R]` 交错布局及安全 SIMD 或自动向量化直卷积。记录标量对照和实际降耗，审计的 >90% 降耗是分数延迟内循环的优化目标。
- 当距离小于 1 m 且启用 `near_field_dvf` 时，按 Spagnol 2017 的**一阶高架 IIR** 建模。根据每耳入射角、归一化距离 $\rho=\max(1,d/a)$ 和用户半径求低/高频增益及转折频率，极近距离软限幅，接近 1 m 时回到直通。平滑每块系数并检验稳定性、低频 ILD 与 ITD。使用 SAF 的 ISC 文件时保留对应版权和许可。
- `slot_id` 索引直接寻址并核对 `generation`，复用槽位不得带入旧声部。Top-K 默认 16，可设 0–64。综合至少 50 ms 的能量积分、距离、瞬态、前方权重及约 3 dB 滞回，最短驻留 50 ms。强制变更、断流和声部消失另行处理。静音间隙、同分对象与新声部淡入都要测试。

### 3.3 P1 · Path B、相干交接和 LFE

#### HOA 总线和离线求解器

除 LFE 外的床、上混床和溢出对象按实际方向累加到连续的 3OA（16 路）或 4OA（25 路）总线。编码成本随声源数增加，解码成本由阶数与核长决定。4 阶必须真正贡献音频。除双边编码必需的几何延迟外，溢出对象不再逐个运行直达声部。

1. 以 0 阶相位延迟居中，令 $f_c=\max(1000,\min(f_s/2,Nc/(2\pi a)))$。低频用复数加权 LS。正则项按阶取 $\lambda\,\mathrm{diag}(1+n(n+1))$，记录求解矩阵条件数并控制在 100 以下（**禁止复用上游 `tears-adapter` 未正则化、容忍条件数达 $10^7$ 的 Cholesky 求解，避免底部截断 SOFA 增益爆炸**）。高频用 MagLS-PC，从过渡前 5 个频点估计相位增量 $\Delta\phi$，以 $\arg(YD_{k-1})+\Delta\phi$ 延续（**禁止用每耳单一标量全局群延迟 `step` 替代逐方向相位延续，避免在大 ITD 或早反射场景崩溃**），目标幅度来自实测 HRTF 或同一 DTF；IFFT 后的因果截断可借鉴 1 ms 外沿 $\sin^2$ Hann 窗平滑。过渡带宽 $b>0$ 以倍频程计，$\alpha(f)=\mathrm{clamp}(0.5+\ln(f/f_c)/(b\ln 2),0,1)$。DC 使用带符号实部，Nyquist 同样保持实数。
2. 已知床与溢出方向的 **BiMagLS** 用双球谐总线。离线去除左右耳几何相位 $e^{-jka\cos\gamma_{L,R}}$，截止改为 $\max(3000,Nc/(2\pi a))$ 并限制在 Nyquist 内，实时分耳编码时恢复相应几何分数延迟。验证相位符号与恢复次数。普通 MagLS-PC 和 BiMagLS 分档测量。
3. 用同一球面积分计算目标与重建的 $2\times2$ 复 Hermitian 漫射场协方差。CovConst 采用 SVD 或等价 Hermitian 谱分解求平方根和正则逆，特征值下限为 $10^{-6}\lambda_\mathrm{max}+10^{-12}$。覆盖直流、低能量、近奇异矩阵与 Nyquist。恢复共同延迟，输出因果实数 FIR，另测协方差残差与截窗误差。

#### 实时解码、姿态与 A↔B

- Ivanic–Ruedenberg 实球谐旋转按阶分块，预计算 `uvw_tables`，每 32 个采样分段 SLERP。可跳过绝对值小于 $10^{-5}$ 的矩阵项，须用稠密参考确认误差符合 G1，**禁止引入 ROAR 内置旋转器的 1.0° 死区量化（慢速转头会产生阶梯顿挫）**。姿态输入刷新率见 §4.3。
- `realfft` 分块解码可借鉴不可变 `Arc<Profile>` + 零分配 UPOLA `Stage` 结构，按输入通道共享频谱历史，环形缓冲分两段连续遍历，核预乘 `1/fft_size`。每个输出分区累加完再做两次 IFFT。中矢面对称性经核验证后才允许按 $m\ge0$ 与 $m<0$ 拆分 M/S，目标是将该分支核存储和频域乘加减半。非对称个体 SOFA 与 BiMagLS 使用融合的立体声双核。优化前后必须在同一输入上对照。
- 两路共用目标耳形、头径与时间原点。取 $\tau_\mathrm{ref}=\max(\bar\tau_A,\tau_\mathrm{decorr},\bar\tau_B)$，未启用的去相关器不引入延迟。只补偿共同延迟，保留真实耳间差，汇合误差 **< 0.05 sample**。换路用 **32–64 ms** 等功率 cos/sin 淡化与 **≥ 50 ms** 滞回。测相干叠加、静音再起、反向切换、跨块尾音和实际 `rendererDelayFrames`。
- 离散 `LowFrequency` 或 `SceneFrame.lfe` 只允许出现一次。L/R 等幅叠加，完全绕过 HRIR、HOA、SDN、FDN、BRIR、头姿和 Crossfeed（**严禁复现上游 OBR 将 `SP_LFE` 当作 `(0°, -30°)` 虚拟扬声器编入旋转 3OA 场的缺陷**）。模式 1 单位旁路，模式 2/3 各自采用平滑增益，默认 0 dB。双耳校准后的左右差异须与旁路测点区分。
- **P1 平台协同与原生 HOA+对象联合接入扩展**：① `SceneFrame` 预留可选 `hoa_scenes: &[HoaSceneSlice]`（0–4OA ACN/SN3D），以便接入去扬声器渲染器的 `libiamf` v2 元素边界（LPCM/Opus/FLAC，重构去掉上游 `iamf.rs`/`lfe_band.rs` 的实时线程 `Vec`/`Cow` 堆分配）后，同步服务扬声器 OLR 与混合双耳（动态对象进 Path A、原生 HOA 进 Path B）；② 扬声器 OLR 升级 `ROAR 1.2.1` + 前 7 份 Opt5 补丁（跳过 `obr.patch`），统一输入合入 `dda6464` PCM 切空间节拍重置，立体声 ASIO 补齐 `buffersReady` 停播清零、`>48 kHz` 8 ms 队列下限与事件驱动 `nsp_asio_service_wait`。

### 3.4 P2 · 动态外化、参考监听和实测房间

P2 以下列方案为后续目标。P0 的声道对称、旧四通道矩阵或简单房间尾音不能证明这些能力已就绪。

#### Path C 三轨与真实房间对齐

1. **直达声**。耳廓谱平滑带宽不超过 1 ERB。按世界系的声源方向计算 `drr_front_protect_db`，例如以 $-d_\mathrm{max}\exp(-\theta^2/(2\sigma^2))$ dB 衰减前方房间发送量。转头只变入耳方向，不令整体混响泵动。用户可调房间深度。控制室 12–14 dB、影院 9–10 dB 的 DRR 仅为试调起点。
2. **0–50 ms 早反射**。按听室尺寸、听者位置、墙面材质和测得的 RT60/早反射包络校准房间发散效应（RDE）。六墙一阶 SDN 按镜像路径合成，衰减为 $1/(d_{sw}+d_{wl})$，可加二阶各向同性散射。每条反射按 3DoF/6DoF 头姿和入射方向生成非同相双耳响应。控制线程拟合一至二阶最小相位墙面吸收 IIR 并原子发布。音频线程只插值稳定系数、执行 Thiran 分数延迟与散射。禁止回调内跑 `invfreqz` 或靠逐条限幅掩盖不稳定。
3. **50 ms 后晚尾**。8–16 条延迟线、四级参量幺正 Scattering-FDN 离线优化，固化矩阵与分频带吸收参数。按采样率换算毫秒延迟和扩散全通，避免运行时随机改长度。保留 4ch FOA 或双耳去相关尾音，瞬态先分离再回加。融合每秒 1,500 脉冲的双耳 DVN，$\Delta t_m\sim U[-d/c,+d/c]$，验证正负抖动及唯一的 Nyquist 点。按实际状态在混合时间 $t_m$ 附近等功率交接，不预扣零状态 IR，也不只保留全向 W。G6 以有符号的 $\sin(x)/x$ 为设计参考，它描述理想各向同性场，真人头部有衍射时需另报偏差。

#### 模式 1 与模式 3

- **参考 Crossfeed**。$M=(L+R)/2$，$S=(L-R)/2$。严格保留 $M$ 并只处理 $S$，以一至二阶 500–700 Hz ILD 滤波、最小相位或全通微延迟 150–300 µs 塑形，低频平衡可选 Baxandall。全频单声道目标为 0.000 dB 纹波、0° 相差。旧参数范围也要测极值、侧声道峰值和低频极性，避免 `feed > 1` 和同侧延迟相减。LFE 在末端独立叠加。
- **实测 BRIR**。`MeasuredRoom` 直接接收完整 17 路床及虚拟扬声器重投影对象，LFE 旁路。加载 Impulcifer 32 位多通道 WAV 和 P1 的 4D SOFA，保留左/右、扬声器、方向和可用的多朝向信息。按 −50 dB 起点的全局最小值裁头，保留最早到达和耳间差，头尾半 Hann 窗。用 Lundeby 噪底与 RT60 估计，只允许 `decay_trim_s` 缩短衰减。按能量/RMS 归一化并校验增益、余量和有限性，解决长尾的 `L1 > 32` 误拒，同时保留普通输出卷积器的保护。
- **时限**。`realfft` 多级 NUPOLS 以 64 / 512 / 4096 采样分段。头部覆盖最早到达，尾部 FFT、频域乘加、IFFT 的工作量按每个头块分摊或交给有界无锁工作槽。检验截止时间、最坏块、欠载与溢出。控制线程异步准备 SOFA/BRIR，新旧资源用原子快照和 20 ms 等功率淡化切换，失败保留旧资源，回收放在非音频线程。

## 4. 个性化、校准、诊断与头追

### 4.1 P3 · 约两分钟的 HRTF 选择

- P1 先验证 SADIE II、HUTUBS 文件可读及正确渲染。默认候选为有完整来源记录的 SADIE II v2-2 真人样本。旧 SADIE 镜像可能含非商用条款。随包提供、用户导入和可选下载是不同的授权场景。内置解析核或合成夹具不得标成实测真人。
- P3 在获准的 SADIE II 与可选 HUTUBS 上统一坐标、测量基准、网格和头径，保留署名。离线按 Barumerli 的 58 维听觉特征（ITD、ILD、双耳各 28 个 700 Hz–18 kHz ERB 谱带）、44 阶 SHMAX 和 2,112 点 t-design 聚类建树。记录跨库偏差、重复受试者和缺失方向。
- 在线用宽带信号、前后和仰角轨迹做 **6–8 轮** 等响度贝叶斯成对 A/B，头宽可作先验并允许微调。保留候选、重复一致性与用户退出路径。效果由盲听判定。SPARO、NIIRF 等只可另作离线稀疏重建实验，需明确训练数据、模型许可和 CPU 成本。

### 4.2 P3 · HpTF 和 Observatory

耳机校准独立于方向 DTF 和房间深度，在控制线程准备，由 Croksor 的 `output_processing::Processor` 对两声道执行。保留独立的校正强度、房间深度、左右平衡和可选 1–8 kHz 自校向导。自动化测试均静默。

1. **L0**。导入 AutoEq/REW，按测具与目标区分 B&K 5128、GRAS 711、JM-1 和 LMG 5128 0.6。转换表需注明来源与适用耳机。可调 Harman 2019 / DFMod 的 125 Hz 与 2.5 kHz 搁架。采用 1/12 oct 与 2.0 oct 的二阶 Savitzky–Golay 平滑，在 6–8 kHz 对数频率上用 sigmoid 连续过渡。8–11.5 kHz 保护耳甲腔陷波，10 kHz 以上控制整体能量。双向斜率 ≤18 dB/oct，窄谷提升设计上限 +6 dB，留出前级余量。
2. **L1**。五次摘戴分别测左右 HpIR。在分贝域取上包络 $\mu(f)+k\sigma(f)$。按未平滑谱与 1/2 oct 平滑谱的差设计 Gómez Bolaños 式频变正则，用 Norcross 逆滤波 $S^*D/(|S|^2+\beta|\epsilon|^2)$。以 ≥8 倍零填充、Hilbert 同态最小相位转换、陷波限幅与 1 kHz 通带锚定生成 FIR，送入 2ch UPOLS。对截窗后的系数再测峰值和通带，不能全局衰减来掩盖超限。$k$ 和正则系数须报告实选值及敏感性，原论文默认值仍待确认。
3. **Binaspect**。从明确标注的双耳测点通过有界队列送到 Rust 分析线程，使用 Hann 窗、4096 点 STFT、步长 1024，门限 −35 dBFS，排除静音。ITD 用 50–620 Hz、±880 µs、400 个直方图区间。ILD/ILR 用 1700–4600 Hz，有界比率可做三次锐化。分频 IC、频谱熵 SE、声像峰宽与零滞后相关分开显示。
4. **界面**。10 Hz WebSocket 传递 `ITD_hist`、`ILR_hist`、`ITD_spect_diff`、真实头姿以及 `binauralMetrics` 的 `mode/direct/overflow/beds/fading/age_us/ild_db/ic`。`listener-follow.js` 用 `directPose` 驱动 WebGL2，断流标记失效，不能把合成倾角显示为实测。补齐 `roomDimsM`、`drrFrontProtectDb`、`headTracking`、`outputProcessing.loudness`、路径预检、HpTF/AutoEq 预设和采样率联动。英语和中文键及占位符完全一致，验证 WCAG 2.2 AA 对比度、键盘和错误提示。

### 4.3 P2 · 400 Hz 头追与 Windows 11 端点保护

| 输入 | 帧与单位 | 处理 |
|---|---|---|
| CCTrack USB-CDC | COBS + CRC-16/CCITT-FALSE，`type=0x01` 的 QUAT 载荷 24 B，四元数 wxyz、`ts_us` 为 u32 | 校验长度和校验和，按约 2.5 ms 时间步识别刚打开串口时约 6 帧的陈旧数据，处理时间戳回绕。 |
| Supperware | USB-MIDI SysEx 或 Bridgehead OSC | 检查消息路径、类型和字节序。端口 8000、`/SceneRotator/quaternions` 仅为示例，需核对实际 `Profiles.txt`。 |
| OpenTrack | UDP 4242（强制 `127.0.0.1` loopback），严格 48 B，小端 `f64[6]`，TX/TY/TZ（cm）、Yaw/Pitch/Roll（度） | 可借鉴上游 `obr/tracking.rs` 的严格环回监听、有限/`|deg|<=360` 校验、3-bit 轴反转与 `fresh`/`fault`/`received`/`rejected` 遥测计数，喂给 Merula 6DoF `AtomicHeadPoseSlot`。排空队列取最新完整帧，无设备时间戳时记录接收时刻。**断流超时必须执行平滑回归（禁止上游 `tracking.rs` 超过 `timeout_ms` 后单 10 ms 块内暴力甩回单位四元数）**。 |

独立 I/O 线程在换轴、单位换算和四元数归一化后调用 `nsp_pipeline_set_head_pose`。Rust ABI 和 `binaural.zig` 使用同一 QPC 纳秒时钟。`flags` 的 bit 0 为跟踪有效，bit 1 为位置有效，bit 2 触发回中，$q_\mathrm{rel}=q_\mathrm{zero}^{*}\otimes q_\mathrm{cur}$。原子快照必须有界重读、失败保持最近完整值、报告过期。若把 `Snapshot<9>` 从 SeqCst 优化为 Acquire/Release，须先证明发布和读取顺序能排除撕裂，并用并发测试复核。

按设备缓冲估计做阻尼角速度预测，预测上限 15 ms。480 帧内按 4 × 120 帧（2.5 ms）刷新和 SLERP，旋转矩阵再按 §3.3 分段。连续离线计算四个子块不保证真实时间间隔，需测量调度和物理延迟。可另行评估 14 位 USB-MIDI、ADM-OSC 或外部摄像头进程。无许可代码和需未签名内核驱动的路径不纳入产品。

WASAPI 初始化、目标设备变更或 `ConfigurationChanged` 时，按端点 ID 读取 WinRT `SpatialAudioDeviceConfiguration::GetForDeviceId` 的 `ActiveSpatialAudioFormat`，并用 `ISpatialAudioClient::GetMaxDynamicObjectCount` 交叉验证。以实际格式匹配 Windows Sonic、Dolby Atmos for Headphones 与 DTS Headphone:X。仅有激活成功、支持掩码、默认格式或注册表推断时不能认定开启。未知、不可用和关闭分别上报。确认重复空间化风险时通知 Web Portal 和托盘，提供切换 WASAPI 独占或按用户配置自动透传的保护。G8 之外还要记录已知四态和设备切换的检出矩阵，目标为受测三种启用态全部告警、关闭态无误报。

## 5. 实时与性能

### 5.1 线程职责

- **控制线程**负责文件权限和内容检查、解压、重采样、三角剖分、最小相位、矩阵求解、房间系数、FFT 计划及缓存。先构造、后发布、非音频线程回收，处理退休队列满和连续替换。
- **渲染和写入热路径**使用预分配存储，禁止堆分配和析构、阻塞锁、文件/网络 I/O、神经推理与 panic。大数组移入引擎或入口结构，P0 热栈 **<16 KiB**。给出发布构建中回调链最大同时存活栈用量的依据。单个函数的栈帧、源码估算或分配计数均不能独自证明整条链。
- **诊断、头追和 UI**用有界队列或原子快照解耦。压力测试同时观察拒收、丢帧、延迟、零值与缺测标志。`#![forbid(unsafe_code)]` 适用于核心库，FFI 从 Croksor 进入。

### 5.2 时限与测量

| 阶段 | 目标 | 最低证据 |
|---|---|---|
| P1 空间核心 | 160 个活动动态对象 + 17 床，48 kHz / 480 帧，单核每块 <2.0 ms，即 10 ms 周期的 <20% | 固定输入和构建，记录 CPU、线程与核心、预热、块数、K、阶数、真实核长、模式和参考文件，给出均值、分位数、最大值、超时以及 P1/P2 的火焰图和 L1/L2 缓存数据。分别测稳态、移动和换路。 |
| P2 实测房间 | NUPOLS 块耗时 P99.9 <1.3 × 均值 | 覆盖 64/512/4096 周期重合、长尾、切换和回收，保留时间序列、欠载及极值。 |
| P2 运动到声音 | 目标 10–15 ms，验收 **<15 ms**，优选 <10 ms | Windows 11、400 Hz USB-CDC IMU、WASAPI Exclusive 128 帧和 ASIO 分测。用物理运动触发和输出测量对齐时钟，报告分布及异常。 |

400 Hz 的采样周期约 2.5 ms，48 kHz 下 128 帧约 2.67 ms，48 帧前瞻为 1 ms。另计传输、排队、共同延迟、滤波器、重采样、驱动及 DAC。零额外分块等待不能消除真实传播和群延迟。姿态预测不能从实测时延中直接扣除。

## 6. 参考实现、平台扩展与许可

保留 Croksor 的 ROAR/OLR 扬声器后端，并计划在 P1 将扬声器 OLR 升级至 `AOMediaCodec/roar v1.2.1`（`9db9db3`）+ 前 7 份模块化 Opt5 补丁（`host`/`recovery`/`realtime`/`silence`/`reuse`/`lookup`/`opt5`），**明确排除 `roar-1.2.1-obr.patch`**。`aom-roar` OBR 仅作离线 3OA 对照，固定输入、预设、采样率、电平和版本。其内置 Rice 核的生成脚本和求解算法未核实，不推断其使用 MagLS 或 BiMagLS。若要直接复用资产，须先处理 BSD-3-Clause-Clear、AOM Patent License 1.0 §1.2.1 / §1.3 及来源问题。

双耳核心采用 Apache-2.0 纯 Rust，第三方依赖和数据按各自许可保留声明。上游 `modules/tears-adapter/` 与 `modules/aes67/`、配置安全栈、AppX 身份表、PCM 节拍重置与离线测试工具均为 Apache-2.0，净室适配时按 Apache-2.0 §4 保留 `BestGreed/NativeSpatialPipe` 与 `ModerRAS` 署名及改动说明。P2 若扩展开放网络输出 `modules/aes67/`（零外部依赖），**禁止原样上线其 2 点线性插值 `clock_servo.rs`**，必须替换为 Merula 现成的 AVX2 96-tap Kaiser-sinc 多相 ASRC 并覆盖 4 ms ptime，暴露 `aes67.ptp.pinnedGm` 与 `module_guard` 白名单，改用混合定时+短自旋降低核耗。`modules/media-foundation/iamf/` 与 `modules/inferno-windows/` 严格保持 GPL 隔离，严禁链入 Apache-2.0 核心，且禁止引入非自由 `fdk-aac` 与非合规 `experimental-opus-flac.patch`。参考算法、移植源码、分发预烘焙核、用户自有导入要分别记录。许可清单和仍待查证的文献、设备、数据限制见[研究报告 §5、§7](./RESEARCH-REPORT.md)、[上游三分支审计 §2.7/§6](./UPSTREAM-3BRANCH-AUDIT.md)与[交接 §2.3](./FOUNDATION-HANDOFF.md)。

## 7. 验收协议

### 7.1 G1–G9

[交接 §4 的 T1–T9](./FOUNDATION-HANDOFF.md)验证接口和已实现路径。G 项要求对应阶段的完整处理链。每个数值记录刺激、单位、测点、参考、误差定义、最差输入、预期和实测，原始结果可复现。自动化只做静默离线渲染。硬件、授权样本和受控盲听单列，不能用离线通过代替。

| 门控 | 归属 | 测法与阈值 |
|---|---|---|
| G1 | P1 · T1 | 基轴、斜向、组合旋转、平移、床与 0–4 阶 ACN/SN3D↔N3D。坐标、正交性与归一化往返误差 <1e−6，无符号反转。 |
| G2 | P1 · T2/T4 | 对每个槽、床与 HOA 通道错位注入正负脉冲，覆盖跨块尾部。与独立时域参考对齐的残差 <−110 dB，无异常直流或非有限值。LFE 到方向及房间的串扰严格为零（−∞ dB），且在 360° 头转下保持左右等幅零旋转。 |
| G3 | P1 · T3 | 31.5、40、50、63、100、125、250、500、1000、1500 Hz 正弦及倍频程粉噪。对 A、真实 B 及交接分别测量。校正相位绕回，ITD 绝对误差 <20 µs，低于 200 Hz 不合并为单声道。 |
| G4 | P1 · T5 | 水平 360°、中矢面 −45° 到 +90°、快速转头与换路。2–16 kHz 相对静态邻域最大额外陷波 <1.5 dB。评估块内外导数、残差和 THD，无拉链噪声。共同延迟交接误差 <0.05 sample。 |
| G5 | P1 · T6 空间部分 | 对真实方向网格做面积加权功率平均。A/B 的 2–4 kHz DFEQ 相对平坦目标偏差 ≤±1.5 dB，并补充 CI 内置 3OA/4OA 合成球头 SOFA 10-in-11 留出法校验（参考上游 `Test-TearsFit.py`），报告带外、稀疏插值及底部截断条件数误差。 |
| G5 | P3 · T7 | 对实际 L1 逆 FIR 注入单位脉冲，记录因果起点和主峰位置。**主峰前能量 <−120 dBFS**，设计提升 ≤+6 dB，实测容差 ≤+6.05 dB，1 kHz 通带绝对偏移 <0.2 dB。最小相位本身不保证主峰在首点。 |
| G6 | P2 · T6 晚尾部分 | 在 500 Hz–8 kHz 比较有符号双耳相干与 $\mathrm{sinc}(2\pi f d_\mathrm{ear}/c)$，RMS 偏差 <0.15。跨 $t_m$ 的 Schroeder EDC 单调，台阶 <0.5 dB。另测 RT60、非同相早反射和回声密度。 |
| G7 | P2 · T8，P3 校准后回归 | 对同一粉噪与节目测三模式 BS.1770-5 集成响度（可用双精度 7.1.4 校准脚本与 FFmpeg 交叉核验，参考上游 `measure_scene_loudness.py`），任意两者绝对差 ≤0.5 LU。输出处理后含切换的 4× 真峰值 ≤−1.0 dBTP。 |
| G8 | P2 · T9 扩展 | 预热后至少 1,000 块，含最大负载、姿态、增删对象、热切和断流。渲染与写入回调 alloc、dealloc、锁等待均为零。分配计数、锁检查及丢块记录分开提供。 |
| G9 | P3 · 诊断与盲听 | 与固定的 `aom-roar` 3OA 基线配对比较。预先确定定位直方图峰宽、回归区间和统计方法，要求前景峰宽显著收窄并报告 SE、ITD/ILD 分布、效应量与置信区间。静音不得形成定位峰。 |

### 7.2 受控听评

P1、P2、P3 发布前另行安排经授权的受控听评。以 ITU-R BS.1116-3 双盲三刺激隐藏参考检验细微损伤，以 ITU-R BS.1534-3 MUSHRA 比较候选、隐藏参考、可复现的 3.5/7 kHz 低通锚点及适用的 OBR 对照。固定响度、声压校准、安全范围、随机顺序、样本量和统计方案。分别报告方位与仰角误差、前后反转、外化、表观声源宽度、包围感与音色。保存缺测、盲法、效应量和区间估计，按设计选用重复测量或非参数检验并校正多重比较。离线回归不触发播放或更改系统音频设置。

## 8. 阶段责任与交接

| 阶段 | 主责与交付 | 退出依据 |
|---|---|---|
| P0 · 基础可靠性 | Loop 4 `IVUmqCctgM0` 汇总。Loop 1 核对入口和床，Loop 2 核对姿态、模式和尾音，Loop 3 核对双声道配置和界面。 | T1–T9、故障注入、SDK 声道位、跨层状态、兼容性、CI、许可、热栈与清单。 |
| P1 · 核心定位 | Loop 1 `zpm0_WtiI6Y` 向 Loop 2/3 交付 SOFA、姿态坐标、A/B 核和测试向量。 | G1–G5 空间部分、采样率、交接误差、真实文件和 §5 的单核预算。 |
| P2 · 外化和追踪 | Loop 2 `HqZTNO6vfrA` 向 Loop 3 交付房间、BRIR、模式、真实姿态、端点冲突与电平。 | G6–G8、NUPOLS 抖动、Windows 四态和物理运动到声音证据。 |
| P3 · 个性化与界面 | Loop 3 `RKawVBD_8hk` 向 Loop 4 交付耳机校准、选耳、诊断和可访问性。 | G5 耳机部分、G7 回归、G9、EN/ZH、WCAG 2.2 AA、DOM/Playwright/Python 和听评。 |

Loop 4 逐阶段核对下游实际消费、许可证、清单、兼容路径和缺测。发现反例用 `BLOCKED`，未取得必要证据用 `NOT READY`，本阶段硬性要求和前序交接均有证据时才能判 `PASS`。研发进展、静默测试、目标机器性能和发布听评分栏记录。执行顺序和文件归属见[工程交接](./FOUNDATION-HANDOFF.md)。
