# Merula 双耳渲染技术调研报告与工程勘误

> 初版调研基线为 `creep-crow/Merula` 的 `7643ac6`。后续审计使用 `2576ba1` 及当时的工作区。
> 调研基准日为 2026-12-27。本文保留当时的厂商资料、论文、价格、版本及研究过程，结论受样本和可访问资料所限。
> **阅读顺序**　研究来源见本文 §2–6、§8。后续核对和未解决事项见 §7 及[审计升级方案](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md) §3–6。阶段范围、目标值和验收分别看[架构规格](./ARCHITECTURE.md)、[工程交接](./FOUNDATION-HANDOFF.md)与[验证记录](./VALIDATION.md)。协作职责见 [Stitch 指南](./STITCH-LOOP-GUIDE.md)。

---

## 0. 初版调研方法与证据范围

下文记录初版的检索来源、比较框架和限制。检索到书目信息、读到作者实现、取得全文和在目标机复现是不同等级的证据。厂商宣称、论文实验数值和算法比较不能直接当成 Merula 的实测结果。

### 0.1 多通道调研与仲裁流水线
- **6 路并行深度调研（`Gemini Helium (High)`）**：
  1. **商业与 OS 平台渲染器**（Windows Spatial Sound / Apple Spatial Audio & PHASE / Dolby Atmos Renderer & AC-4 IMS / Sony 360RA & 360VME & 360SSM / DTS）。
  2. **专业虚拟监听软硬件与 Windows 开源社区链**（Smyth Realiser A16 / Genelec Aural ID / Dear Reality / Waves Nx / Steven Slate VSX / Sonarworks VM & VM PRO / dsoniq Realphones 2 / APL VIRTUOSO v2 & pHRTF / FLUX SPAT Revolution / Goodhertz CanOpener / Acustica Sienna / Impulcifer / AutoEq / Equalizer APO / HeSuVi / Cavern / JamesDSP）。
  3. **开源空间音频 SDK、开放标准与 Rust/C++ DSP 生态**（Steam Audio / Resonance Audio / Meta XR / SAF / SPARTA / IEM / libmysofa / OpenAL Soft / 3DTI / EBU EAR & BEAR / AOMedia IAMF & OAR & ROAR / MPEG-I 6DoF / AES69-2022 SOFA 2.1 / crates.io 生态）。
  4. **学术前沿双耳 DSP 算法**（LS / DFEQ / TA / MagLS / BiMagLS / eMagLS / DirAC / HO-DirAC / COMPASS / HO-SIRR / SUpDEq / MC-TA / 最小相位+纯 ITD+分数延迟 / NFC-HOA / DVF / Google OBR）。
  5. **HRTF 个性化、BEM 仿真、神经算子与个体 HpTF 校准**（开放 SOFA 数据集许可审计 / Mesh2HRTF / 摄影测量证伪实验 / HRTF Field / NIIRF / RANF / SPARO / GeoAtt / GraphNF-SCA / 感知 A/B 筛选 / 佩戴方差与正则化逆滤波）。
  6. **听觉外化、动态房间/BRIR 合成、房间发散效应（RDE）与低延迟头部追踪**（Plenge 预期匹配 / Catic / Hassager / Werner / Neidhardt 感知混合时间 / ISM / SDN / 无染色微型 FDN / DVN / Common-Slope / Windows USB-IMU & OSC & OpenTrack & AirPods & MediaPipe 生态 / 近场声学与 Crossfeed）。
- **两轮独立事实仲裁（`Gemini Hydrogen (High)`）**：逐项复核厂商停服/版本状态、Apache-2.0 兼容性、论文作者/DOI 勘误、`AOMediaCodec/roar` (`v1.2.1`) 源码级边界、SONICOM 数据集许可冲突及 `arXiv:2612.06005v1` 预印本内部矛盾。
- **本地代码审计与一手声学标准深挖**：全量只读审计 `d:\merula`（971 个受 `docs/core-source-manifest.json` 门控的受管文件），检索本地 `acoustics-kb`（`E:\knowledge_base\knowledge_base`：188 篇标准与专著、41,372 个知识块），并核验同步本地 `immersive-audio` 技能库（确认本地 `2026-11-28` 版本在 9 份 Markdown 文档上为远端 `shawnxxxqazwsx/personal-skills` 提交 `16095214` 的严格超集，仅补齐缺失的 `agents/openai.yaml`）。

### 0.2 透明兜底声明（`local-basalt` 网关状态）
- **强制透明披露**：本次调研执行环境未安装/未挂载 `cursor`（`cursor-bridge`）MCP 服务，因此 **`local-basalt` 本地无审查网关不可用（原因：MCP 未安装/未挂载），本轮未能满足 1–2 路本地网关并行要求**。
- 初版通过并行检索、HTTP/API 抽验与本地声学资料交叉核对。受 SPA 渲染、付费墙、反爬或证书链影响的部分见 §7。

---

## 1. 调研摘要与监听场景

### 1.1 桌面双耳渲染的常见限制
初版比较了商业操作系统、专业虚拟监听、Windows 社区工具和开源 SDK 四类方案。以下为样本范围内的设计取舍。

1. **系统接口**。个性化资料的可导出性、对象配额、距离和房间建模能力各异。Windows 混音后的 APO 一般不能恢复混音前的 3D 对象流。
2. **专业监听**。专用硬件、测量、在线授权、操作系统支持与软件维护周期会影响长期使用，具体版本和限制见 §2.2。
3. **社区工具**。传统静态 7.1 卷积链适合已有 BRIR，但不能从已混音的声道恢复原始动态对象和高度元数据。
4. **开源引擎**。逐对象卷积成本与声源数相关。低阶 HOA 有空间带宽限制。许可证、求解器、静态或动态房间和个体补偿能力也会影响选型。

### 1.2 Merula 的设计起点
初版审查了 `7643ac6` 的入口、渲染和输出链。后续 P0 保留这些接口的兼容路径。
- `native-capture` 与 `native-receiver` 构成原生空间入口。160 为标准单路对象预算，真实配额取决于端点。`media-foundation`、`pcm-capture` 和可选上混为另外的输入来源。
- Croksor 既有参数 EQ、分块卷积、限幅和输出后端可用作下游基础。128 帧在 48 kHz 下约 2.67 ms，仅为缓冲区时长。双耳面向 WASAPI/ASIO，旧 AoIP 输出另走原路径。

产品目标是同一播放链的三种监听模式。编解码器、商业工具和制作端术语仅用于说明输入来源或比较场景。
- **模式 1 · Reference Crossfeed**。用互补 M/S 检查单声道平衡与瞬态，房间旁路。
- **模式 2 · Dynamic Hybrid Spatial**。直达对象和共享 3OA/4OA 总线在 P1 验收。P2 加入六墙 SDN、8–16 线 Scattering-FDN、双耳 DVN 和 400 Hz 头追。
- **模式 3 · Measured Control-Room BRIR**。以 Impulcifer 多通道 WAV 与 SOFA `SingleRoomMIMOSRIR` 为 P2 的目标输入。

---

## 2. 四大阵营全景深度解剖（Complete 4-Camp Industry Teardown）

### 2.1 阵营一：OS 平台与商业闭环空间音频渲染器

#### 1) Windows Spatial Audio（`ISpatialAudioClient` / Windows Sonic / Dolby Access / DTS Sound Unbound）
- **官方对象与床层配额（Microsoft Learn & Xbox GDK 一手核验）**：
  - `AudioObjectType` 定义 `AudioObjectType_Dynamic` 及 **17 个静态床声道（`8.1.4.4`）**（Front L/R/C、Side L/R、Back L/R、TopFront L/R、TopBack L/R、BottomFront L/R、BottomBack L/R、BackCenter、LowFrequency，另含 `StereoLeft`/`StereoRight`）。`AudioObjectType_LowFrequency`（LFE）**不做空间化且不计入空间对象配额**。
  - **Windows build 22621（五月维护更新起）**：Dolby Atmos（耳机/内置扬声器）、DTS Headphone:X / DTS:X Ultra、Windows Sonic（耳机）均提升至 **17 static (`8.1.4.4`) + 128 dynamic**（此前旧版 Windows 分别仅为 `16` / `32` / `112`；HoloLens 2 硬件卸载为 `31`）。HDMI 家庭影院模式下，Dolby Atmos HDMI 为 `7.1.4 (12) + 20 dynamic`，DTS:X HDMI 为 `8.1.4.4 (17) + 32 dynamic`。
  - **Xbox Series X|S（GDK ≥ 2303 硬件卸载）**：Windows Sonic `220`、DTS Headphone:X `200`、Dolby Atmos Headphones `128`、Atmos/DTS:X HDMI 均为 `20`。
- **硬性退化与架构边界**：
  - 若用户在 Windows 声音设置中未启用空间音效，`ISpatialAudioClient::GetMaxDynamicObjectCount()` 直接返回 **`0`**。
  - `ISpatialAudioClient2` 新增 `GetMaxFrameCountForCategory` / `IsOffloadCapable` 大缓冲节能卸载；`ISpatialAudioObjectForHrtf` 与 `ISpatialAudioObjectForMetadataCommands` 分别面向微软 HRTF 与元数据命令。
  - **微软官方文档明确承认的能力上限**：Windows Spatial Sound 仅提供“**理想球面（idealized sphere）上的方向定位**”；多普勒效应、距离衰减与空气吸收滤波、遮挡/阻挡（occlusion/obstruction）以及环境反射混响全部被推给上游应用/游戏引擎自行实现。
  - **APO 隔断**：Windows APO 分为 **SFX（每流混音前）/ MFX（每模式混音后）/ EFX（端点转换后）**；传统 APO 处理的是已混音的平面声道流，根本无法获取原始 3D 对象坐标与床/对象边界。

#### 2) Apple Spatial Audio（`PHASE` / `AUSpatialMixer` / `AVAudioEnvironmentNode` / Personalized Spatial Audio）
- **API 能力与权限门控（Apple Developer JSON API 核验）**：
  - `PHASE`（iOS 15 / iPadOS 15 / macOS 12 / tvOS 17）提供 `PHASESource` / `PHASEListener` / `PHASEOccluder` / `PHASEMaterial` / `PHASEReverbPreset` 场景声学抽象。
  - 个性化 HRTF 与头追接口包括 `kAudioUnitProperty_SpatialMixerPersonalizedHRTFMode`（macOS 13 / iOS 18 / tvOS 18）、`kAudioUnitProperty_SpatialMixerEnableHeadTracking`（macOS 12.3 / iOS 18 / tvOS 18）与 `AVAudioEnvironmentNode.isListenerHeadTrackingEnabled`（macOS 15 / iOS 18 / tvOS 18），要求声明 `com.apple.developer.spatial-audio.profile-access`（另含 visionOS 2）与 `com.apple.developer.coremotion.head-pose` entitlements。
- **封闭死锁与“双重空间化”陷阱**：
  - **完全闭源且无 `.sofa` 互操作**：Apple **不暴露任何公开 API** 供第三方读取/导出用户 TrueDepth 扫描轮廓，也不允许向 `PHASE`/`AUSpatialMixer` 注入自定义 `.sofa` HRTF。
  - **严格硬件锁定**（`support.apple.com/en-us/102596`）：必须由 iPhone TrueDepth 摄像头（iOS 16+）采集面部与双耳 45°，且仅限 Apple Silicon Mac / Apple OS 设备与指定白名单耳机（AirPods Pro 1/2/3、AirPods Max、AirPods 3+、指定 Beats 型号），对 Windows、有线参考监听耳机及第三方 IMU 零开放。
  - **双重空间化（Double Spatialization）警告**：Apple 官方明确提示 iOS 18 / iPadOS 18 / tvOS 18 默认对游戏叠加系统级空间音频，自带自定义空间引擎的应用必须在 `Info.plist` 设置 `AVGameBypassSystemSpatialAudio` 以防双重 HRTF 严重劣化。此外，Apple 渲染器在消费端忽略 Dolby Atmos 的 Binaural Render Mode 距离元数据，导致制作端与消费端严重翻译割裂。

#### 3) Dolby Atmos Renderer / PHRTF / AC-4 IMS
- **编解码标准与学术核验**：ETSI `TS 103 190-2` 已更新至 `v1.3.1`（`01.03.01_60`，2025-07-29），`TS 103 190-1 v1.4.1` 与 Dolby AC-4 白皮书在线可达；ICASSP 2025 论文（Biswas & Jiang, `arXiv:2409.10210v2`）证实 48 kHz MUSHRA 双耳评测覆盖 **AC-4 Immersive Stereo (IMS)**、**DD+JOC** 与 **AC-4 A-JOC** 解码双耳路径。
- **PHRTF 创作端锁定（Avid 2026-04-28 & Sonarworks 官方静态页核验）**：Dolby 与 Sonarworks 联合推出免费移动扫描工具 **SoundID Tools**（iOS/Android），生成 `.personalized_headphone` 配置文件供 **Pro Tools 2026.4+**、独立 **Dolby Atmos Renderer**（Windows 路径 `ProgramData\Dolby\Dolby Atmos Renderer\Binaural Configurations`）与 **DaVinci Resolve** 使用；官方文档明确限定该功能**仅面向内容创作端而非消费播放设备**。
- **SPA 受限说明**：Dolby Support Community（Salesforce Aura SPA，URL 存在但纯 HTTP 无法渲染正文）上的 `Renderer v5.5/v5.5.1`、`Binaural Render Mode`（`Off/Near/Mid/Far`）、`v5.2->v5.3` 全通滤波器回退及 **Dolby Access 消费端个人 HRTF 于 2025-07-01 停服（2025-06-30 截止下载）** 条目均已在 §7 标注 SPA 限制边界。

#### 4) Sony 360 Reality Audio / 360VME / 360SSM
- **360 Reality Audio**（Fraunhofer IIS 官方核验）：基于 **ISO/IEC MPEG-H 3D Audio** 标准，支持通道/对象/场景混合与接收端双耳化。
- **360VME**（Sony 官方页面核验，FAQ 更新至 `2026.3.1`）：支持 `44.1 / 48 / 96 kHz`、最多 **16 声道**虚拟扬声器环境（支持 Pro Tools 2025.12 / REAPER 7 / Logic Pro 11，Win 11 64-bit / macOS 14–26）。但存在三大硬伤：① **极强硬件锁定**——仅支持 **5 款 Sony 耳机**（开放式 `MDR-MV1`；封闭式 `MDR-M1`、`MDR-Z1R`、`MDR-Z7M2`、`MDR-M1ST`）；② **商业摩擦高**——必须预约工作室或上门使用耳道麦实测约 **30 分钟**，且同时收取测量费与软件授权费；③ **官方健康提示**——FAQ 明确警告“部分用户长时间使用可能出现头晕或类似晕车不适”（静态双耳缺失动态前庭耦合的典型痛点）。
- **360SSM**（Sony 官网核验）：面向实体家庭影院扬声器的波前合成（wavefront synthesis）幻象扬声器方案，**并非耳机双耳渲染器**。

### 2.2 阵营二：专业虚拟监听软硬件（11 套逐一解剖）

| 产品 | 调研时版本或状态 | 技术路线 | 特点 | 使用限制 |
|---|---|---|---|---|
| **Smyth Realiser A16** | SVS Firmware `rev. 2.17` (`2024-01-26`); Win USB `rev 2.9.96.3` | 硬件处理器；入耳麦实测 **PRIR**（房间+音箱+本人耳廓）+ **HPEQ** + 实时头追；单人 ≤24ch / 双人 2×16ch | 业界公认唯一逼近“摘下耳机与实体监听不可分辨”的端到端物理标杆 | 极高硬件成本、封闭硬件盒、SD 卡手工管理、无法嵌入 Windows 原生 3D 对象 DSP 链 |
| **Genelec Aural ID 2.x** | 官网在线（€50/年、个人 HRTF €225、`.sofa` €100、买断 €375） | 手机视频 → 云端 3D 网格 → 边界元（BEM）数值解个体 HRTF；支持至 9.1.6 + webcam/OSC 头追 | 物理 BEM 个人 HRTF 且可导出开放 `.sofa`；深度联动 GLM/9320A | 官网明写 **Windows 虚拟声卡与 App "coming end of 2026"**；**无 DAW 插件**；强依赖 MyGenelec 云端 |
| **Dear Reality (`dearVR PRO 2` / `MONITOR`)** | **全面停止开发维护**；License Manager 于 `2025-07-31` 永久停用 | 通用 HRTF + 46 个算法声学环境 + 最高 9.1.6 / 3OA / OSC 头追 | 并入 Sennheiser 后多数插件经 AMBEO 邮件列表免费无激活分发（`dearVR PRO`/`MUSIC` 仍归 Plugin Alliance） | 处于 As-Is 冻结状态，无后续 OS/标准更新保障；通用假头 + 算法早反射染色明显 |
| **Waves Nx / Abbey Road Studio 3** | 订阅制 Essential `$149.99/yr` / Ultimate `$249.99/yr` | 通用数学头模 + 头围/头宽粗调 + 特定控制室建模 + 蓝牙/摄像头头追 | 普及度高、上手快 | 无法匹配个体 4–12 kHz 耳廓峰谷（前后混淆/头内感）；DAW Master 总线挂载存在**误导出污染成品**风险 |
| **Steven Slate VSX** | **VSX 8.0**（自研密闭 Horizon One / 开放平板 Immersion One + `ROOM` / MSX for AirPods Pro） | 固定自研耳机声学 + 定制控制室 DSP | 绕开第三方耳机离散性与佩戴方差，立体声混音翻译口碑极佳 | **重度硬件锁定**，无法服务用户既有高端参考耳机；无原生多对象/HOA/实时头追 |
| **Sonarworks SoundID VM & VM PRO** | VM Add-on + VM PRO（€299 完整 / €199 升级，含 USB-C EREF 双耳麦） | VM: 500+ 耳机库 + 10 消费设备模拟；VM PRO: 实测个人耳道口音箱+房间 | VM PRO 低门槛实现个人实房迁移 | 标准 VM 官网明写 **`offline use not supported`（禁止离线）**；VM PRO 采集强锁 **44.1 kHz** 且 EREF 不能兼作耳机校准麦 |
| **dsoniq Realphones 2** | 官网在线 | 40+ 模拟专业/消费监听系统 + 独立耳机校正与房间环境 | 暴露 **`Correction Amount`（修正量）** 与 **`Emulation Depth`（环境深度）** 两大解耦旋钮，工程极为务实 | 仅限立体声/双耳房间模拟，缺乏原生 3D 对象/HOA/头追闭环 |
| **APL VIRTUOSO v2 & pHRTF** | v2（10 段参量 EQ / 2L Mastering Room / WAV & ADM 播放器）+ pHRTF | 2 张手机耳廓照片 + 头围 → 心理声学深度学习 → **开放 AES69 `.sofa`** | 学院派心理声学口碑强，支持标准 `.sofa` 互操作 | 需 **iLok 激活**；仅限 DAW 插件/独立播放器，无法截获 Windows 系统级空间对象流 |
| **FLUX:: / IRCAM SPAT Revolution** | 文档持续更新至 `26.08.0.50931` | 对象/房间/Binaural/Transaural/WFS/HOA/ADM-OSC 全范式引擎 | 科研与大型现场/制作级全功能标杆 | 定位偏重型制作环境，缺乏轻量级 Windows 系统播放接管与开箱即用个人 HpTF 校准 |
| **Goodhertz CanOpener Studio** | Manual `v3.15`，售价 `$79` | 明确拒绝房间 IR 与耳机 EQ；纯透明交叉馈送（Realism/Amount/Angle）+ Baxandall EQ + M/S + Safe Gain | **核心启示**：大量资深混音师宁选零染色纯交叉馈送，也拒绝劣质虚拟房间的梳状滤波与塑料感 | 仅限传统 2ch 立体声，不提供 3D 空间定位、仰角与动态外化 |
| **Acustica Audio Sienna** | 180+ 耳机；含 System Wide / iOS / Free / Sphere | 采样卷积 + 仪器测量辅以逐副人工听觉微调 | 明确反对“盲目反演 EQ”（如给物理极限单元硬推 +15 dB @ 60 Hz 导致失真） | Acqua 采样架构固有的高 CPU 开销与延迟权衡 |

### 2.3 阵营三：Windows 开源社区链（BRIR / HpTF / 对象生态）
- **Impulcifer（`jaakkopasanen/Impulcifer`）**：开源 Python 3.8 CLI 版“软件 Smyth Realiser”。通过单只实体音箱旋转顺序扫频 + 双耳入耳麦录音，在 `hrir.py` 中完成头尾裁剪（`crop_heads`/`crop_tails`）、左右声道平衡 FIR（`channel_balance_firs`）、目标衰变时间裁剪（`--decay` 控制 RT60）、房间目标曲线校正（`--room_target` / `--no_room_correction`）与耳机逆补偿，输出 32-bit 多通道 WAV。**天花板**：完全静态无头追、重度命令行与 Python 环境摩擦、佩戴方差需手动处理、无原生对象流。
- **AutoEq（`jaakkopasanen/AutoEq` v4.0.0）**。作为优化器和导入格式参考。按后续审计 §3.4 的源代码核对，正增益上限 6 dB，在 6–8 kHz 对数过渡区逐渐从 1/12 oct 平滑放宽到 2.0 oct。测量曲线与程序代码的授权须分别核对。
- **Equalizer APO + HeSuVi**：Windows 社区事实标准的虚拟 7.1 卷积链路。**结构性瓶颈**：彻底被 Windows 传统 7.1 通道拓扑锁死（无法消费原生 3D 对象与高度元数据）、采样率切换脆弱、Windows 系统大版本更新易破坏 APO 挂载、完全无头追。
- **Cavern（`VoidXH/Cavern`）**：无外部依赖 .NET Standard 对象音频引擎（支持 TrueHD Atmos via Truehdd、E-AC-3 JOC、ADM BWF、LAF、QuickEQ、`Distancer` 距离/耳道滤波与 Spike 卷积器，支持导出至 EqAPO/CamillaDSP/Dirac）。缺点是依赖 .NET 运行时，仓库 `CHANGELOG.md` 顶部停留在 `2.0`（2023-04-25），双耳房间外化与开放 SOFA 生态较薄弱。
- **JamesDSP（`JamesDSPManager` / `JDSP4Linux` / `RootlessJamesDSP`）**：Android/Linux 开源 DSP 库（**无官方原生 Windows 桌面端口**），其**自动分段 True-Stereo 分区卷积（LL/LR/RL/RR）**与“均匀增益绝对平坦”插值 FIR/IIR EQ 是极佳的工程参考原语。

### 2.4 阵营四：开源空间音频 SDK、开放标准与 Rust/C++ DSP 生态
- **Steam Audio (`v4.8.1`, 2026-02-11, `Apache-2.0`)**：`OverlapAddConvolutionEffect` + `PFFFT`/IPP；`HRTFInterpolation`（`NearestNeighbor`/`Bilinear`）与 `HRTFPhaseType`（`None`/`SphereITD`/`Full` + `DC/Nyquist` 相位修正）；通过 `IPLReflectionEffect` + `IPLReflectionMixer` 将物理射线/几何反射编码至 Ambisonics 并经 `IPLAmbisonicsBinauralEffect` 解码。逐声源卷积算力线性增长，缺个性化/HpTF。
- **Resonance Audio (`resonance-audio/resonance-audio`, `Apache-2.0`)**：**已归档只读**（原 `google/resonance-audio` 为 404）；采用 `PartitionedFftFilter`（`PFFFT`）将全场景声源编码至单一全局 AmbiX HOA 总线再做一次 HRIR 卷积，受低阶 HOA 混叠限制。
- **Meta XR Audio SDK**：专有 Oculus SDK License 闭源黑盒，不兼容 Apache-2.0。
- **SAF (`v1.3.4`, 2025-10-04)**：**双许可**——核心模块（含 `saf_hoa` 支持 LS/SPR/TA/MagLS、`saf_hrir`、`saf_sofa_reader`、`saf_utility_dvf.h` Spagnol DVF）为 **`ISC`**，但可选模块 `saf_tracker`/`saf_hades` 为 **`GPLv2`**（且依赖 CBLAS/LAPACK，启用 FFTW 亦有 GPL 风险）。
- **SPARTA (`v1.8.2`, 2026-02-10, `GPL-3.0`) & IEM Plug-in Suite (`v1.16.0`, 2026-09-30, `BinauralDecoder v0.6.7`, `GPL-3.0`)**：学术级 MagLS / COMPASS 参考实现，但 **GPL-3.0 与 Merula Apache-2.0 主干不兼容**，仅作算法论文参考，严禁链接或 vendoring。
- **OpenAL Soft (`v1.25.2`, `LGPL-2.0+`) & 3DTI AudioToolkit (`M20231102`, `LGPL-3.0`)**：OpenAL Soft 支持 `full` 逐源或 `ambi1`–`ambi4` 双耳模式及内置 `bs2b.cpp`；3DTI（**核验为 `LGPL-3.0` 而非 GPLv3**，已停更 3 年）将 **ITD 与最小相位 HRIR 解耦**（支持按头围缩放 ITD）并采用球面三角网格重心插值与均匀分块卷积（UPC）。
- **EBU EAR (`2.1.0`, `BSD-3-Clause-Clear`) / `libear` (`Apache-2.0`) / EBU BEAR (`v0.0.1-pre`, 2024-02-16, `Apache-2.0`)**：BEAR 实现 EBU Tech 3396 双耳 ADM 渲染，依赖 `libear` 与南安普顿大学 `s3a-spatialaudio/VISR`（已一手核验 `LICENSE.md` 为 **`ISC`**），但 BEAR 仍处早期 pre-release 且重度 C++/Docker 构建。
- **AOMedia IAMF (`v2.0.0`, 2026-08-10) / OAR (`v1.0.0`, 2026-07-30) / `AOMediaCodec/roar` (`v1.2.1`, `BSD-3-Clause-Clear` + AOM Patent 1.0)**：
  - `libiamf v2.0.1`（2026-10-29）与 `iamf-tools v4.2.0`（2026-12-18）提供开放沉浸音频容器/格式互操作。
  - **对 `AOMediaCodec/roar` (`v1.2.1`) 的源码级深度核验结果**（`ObrImpl` / `audio_element_config.rs` / `ambisonic_binaural_decoder.rs` / `ambisonic_encoder.rs`）：虽包含 `#![forbid(unsafe_code)]` 无分配 `OutputLayout::Binaural`（Merula 锁定在 `b3051102` 且全部 9 份 OLR 补丁与 `desktop_playback.zig:255-268` 当前显式禁用 `mode = "obr"`），但其架构存在 **5 大不可逾越的天花板**：
    1. **无离散对象直通 HRIR 路径**：所有 `ChannelBased` 与 `ObjectBased`（每元素 ≤2 声道）均被强行压入固定 **3OA** 混音床（`SceneBased` 仅支持 1–4 阶，无 BiMagLS/COMPASS）；
    2. **零 `.sofa` 加载与个性化能力**：仅内置 3 组硬编码 48 kHz KU100 Rice 压缩静态滤镜（`Ambient`/`Direct`/`Reverberant`）；
    3. **无动态房间/SDN/FDN/RDE 对齐**；
    4. **无近场 DVF / NFC-HOA**（`ambisonic_encoder.rs` 仅在 `distance < 0.1` 时向全向坍缩衰减）；
    5. **无 HpTF 补偿，无 6DoF**（仅 3DoF 四元数 `AmbisonicRotator`）。
- **MPEG-I Part 4 (`ISO/IEC 23090-4:2025`)**：FDIS 2025-03-25，Verification Test Summary 2026-01-24，Edition 1 已发布，覆盖 6DoF 房间声学，但 ISO/IEC 参考软件不附带必要专利授权，商业落地存在专利池风险。
- **AES69-2022 (SOFA 2.1) 与 `libmysofa` 断层**：SOFA 2.1 新增球谐连续方向表示并以 `SingleRoomMIMOSRIR` 取代弃用的 `MultiSpeakerBRIR`；然而 `hoene/libmysofa` (`r552@685e4c9`, `BSD-3-Clause`) 的 `src/hrtf/check.c` **仅校验 AES69-2015 `SimpleFreeFieldHRIR`**，无法完整支撑现代 BRIR 与球谐 SOFA。
- **Rust 音频生态（crates.io API 核验）**：
  - `sofar 0.4.2`（2026-12-19, `MIT OR Apache-2.0`, Edition 2024）：纯 Rust SOFA 解析与 UPOLS 渲染（依赖 `realfft 3.5.0`、`ringbuf 0.6.0`、`rubato 5.0.1`、`winnow 1.0.4`、`miniz_oxide 0.9.1`），内建无锁热切换（`FilterPublisher`/`RealtimeRenderer`）、独立 `DelayMode` 与 `FilterTransition::Crossfade`。
  - `fft-convolver 0.4.0`（2026-06-15, `MIT`, Edition 2024）：零延迟均匀与**两阶段非均匀分块卷积（NUPOLS）**，使用 `realfft 3.5.0` 并集成 **`rtsan-standalone 0.3.0`** 实时安全消毒校验。
  - 成熟基础件：`rustfft 6.4.1`（Merula 已锁定）、`realfft 3.5.1`（实数 FFT 较 C2C 提速约 2×）、`rubato 5.1.1`、`wide 1.8.0`、`pulp 0.22.3`、`fearless_simd 1.4.0`、`cpal 0.18.2`、`fundsp 0.23.0`、`firewheel 0.15.0`。
  - **避坑项**：`hrtf 0.10.0` 直接使用复数 `rustfft` 对实数信号浪费 ~1× 算力且无 SOFA / 无最小相位-ITD 解耦；`dasp 0.11.0`（2020）与 `ambisonic 0.4.1`（2021）已停更；crates.io 上的 `sofa 0.6.0` 是 CouchDB 客户端，非声学 SOFA。

### 2.5 四大阵营综合能力对照矩阵

| 对比维度 | OS 商业平台 | 专业虚拟监听 | Windows 社区工具 | 开源 SDK 与 Rust | Merula 工程目标（不代表已通过） |
|---|---|---|---|---|---|
| **原生 3D 对象直通** | 仅系统私有流；Win 限理想球面 | 极少（多限立体声/固定床；DAW 有误导出风险） | ❌ 困死 7.1 静态网格 | Steam Audio 线性爆算力；ROAR OBR 压死 3OA | P0 保留原生位置。P1 以 160 对象和 17 床测单核时限。 |
| **开放 `.sofa` 2.1 / 个性化** | ❌ 封闭/仅创作端/限 5 款耳机 | 仅 Aural ID / Virtuoso 开放 `.sofa` | 仅静态 WAV BRIR | `libmysofa` 停留在 AES69-2015；OBR 零 SOFA | P1 读取规定的 3D/4D 约定。P3 受控选择真人档案。 |
| **动态外化与防 RDE** | 静态居多；360VME 提示晕车 | A16 实测极强但昂贵；多数静态房间易染色 | 静态实测强，转头即塌 | 缺少与用户实房对齐的 SDN/FDN/RDE 闭环 | P2 直达谱平滑 ≤1 ERB，六墙 SDN、8–16 线 Scattering-FDN、双耳 DVN 与 RDE。 |
| **鲁棒 HpTF 耳机校准** | 硬件绑定或完全缺失 | Sienna/Realphones 思路佳；VM 禁离线 | AutoEq `>10kHz` 平滑实用但无实测闭环 | 几乎全部空白 | P3 分测夹具转换、五次摘戴上包络、限幅、通带和前振铃。 |
| **低延迟头追** | Apple 锁 AirPods；Win 缺失 | A16/Aural ID/Waves 各异 | ❌ 无头追 | OBR 仅 3DoF；缺原生低抖动硬件总线 | P2 400 Hz 姿态输入，物理运动到声音 <15 ms。 |
| **开源许可与离线运行** | 闭源/订阅/强云端 | 闭源/iLok/断网不可用/Dear Reality 停更 | 宽松但碎片化脆弱 | SPARTA/IEM=GPL3，Mesh2HRTF=EUPL | 核心库采用 Apache-2.0 纯 Rust，资源授权和热路径另验。 |

---

## 3. 行业五大“伪共识”证伪与 2024–2026 实证证据

### 伪共识 1：“手机拍照摄影测量 + BEM 就能普及个体 HRTF”且“KEMAR 是稳妥的默认金标准”
- **2026 双盲 VR 实测直接证伪**（Pirard, Picinali & Poole, `arXiv:2603.24104v1`, N=150 数值 / N=27 VR；及五级个性化横向对比 `arXiv:2606.30114v1`, AES 2026 AVAR, N=19）：
  - **水平面定位相关性 $r$**（对 HRTF 高度钝感）：Measured `0.724` / Hi-Res Synth `0.754` / Random Human `0.718` / KEMAR `0.690` / Photogrammetry (PR) Synth `0.673`。
  - **中矢面仰角定位相关性 $r$**（决定性崩塌）：Measured **`0.566`** ($p<0.001$) / Hi-Res Synth **`0.325`** ($p<0.001$) / **Random Human `0.325`** ($p<0.001$) / **KEMAR `0.039`** ($p=1$, 几乎纯随机) / **PR Synth 趋近 `0`**！
- **物理根因**：72 张照片经 Apple Object Capture 重建的耳廓网格虽保留了粗略 ITD（中位误差 $<35\,\mu\text{s}$），但**耳甲腔与耳轮褶皱的光学遮挡失真彻底毁掉了 4–12 kHz 高频单耳耳廓陷波（pinna notches）**。Li, Zhu & Bao（2026, `arXiv:2612.12910v2`）量化证实：稠密 205 点耳廓地标仅 **`1.65 mm`** 几何误差即造成 **`1.99 dB`** 中位 HRTF 偏移与 **`2.6%`** 第一陷波频移（对比人际自然差异 `5.98 dB / 17.0%`）。
- **高精度扫描的边界**：Poole & Picinali（2026, `arXiv:2608.16722v1`, N=200 数值 / N=20 VR / N=18 SRM）证明 `0.5 mm` 结构光扫描（EinScan Pro 2X）+ Mesh2HRTF 在极平面定位上可追平实测（但省略躯干仍导致低后方仰角残差），而 GNN 超分修复低分摄影测量网格（Pirard et al., `arXiv:2510.02813v1`）与点云去噪（Di Giusto et al., `arXiv:2408.16410v2`）尚未在消费级普通摄像头上突破实用门槛。
- **设计取舍**。优先验证有明确授权的 SADIE II 真人档和可选 HUTUBS，再通过 A/B 和自有 SOFA 导入个性化。KEMAR 仍可作为离线对照，单组受试者的相关系数不足以推断每位用户的偏好。

### 伪共识 2：“仅靠消声室干声 HRTF 或一套静态‘大演播室’ BRIR 就能做好听觉外化”
- **多线索预期匹配机制**：Best et al.（2020, *Trends in Hearing*, `PMC7488874`）综述 Plenge (1972) 记忆匹配模型，外化需要直达声单耳谱、双耳反射动态波动与本体前庭预期三者一致，否则声像立即塌陷为头中定位（IHL）。
- **直达声频谱下限与双耳非同相反射铁律**：
  - Hassager, Gran & Dau（2016, *JASA*）与 Li, Schlieper & Peissig（2019, *Appl. Sci.*）证实：**直达声谱平滑带宽一旦超过 `1 ERB`，外化即显著受损**（侧向声源尤重同侧耳直达谱），而混响尾部谱平滑对外化影响极微。
  - Catic et al.（2013, 2015, *JASA*）证实：真实房间外化依赖直达声与反射声干涉产生的**短时双耳 ILD/IC 波动**；把语音反射声改为**双耳同相（diotic）会剧烈破坏外化**，且对自身双耳线索极弱的 **0° 正前方声源**尤为致命。
- **房间发散效应（RDE）与感知混合时间**：
  - Werner et al.（2016, *QoMEX*; 2021, *Appl. Sci.*）与 Klein, Werner & Mayenfels（2017, *JAES*）证明：当虚拟合成房间声学与听者实际所处小房间的视觉/听觉预期背离时，外化严重崩塌（RDE）；持续主动暴露可缓解（Stitt, Picinali & Katz, 2019, *Sci. Rep.* 中 3/8 被试极角误差追平自身 HRTF 并维持数月）。
  - Neidhardt, Schneiderwind & Klein（2022, *Trends in Hearing*, `PMC9073123`）给出关键设计常数：**小房间感知混合时间为 `30–60 ms`**，`30–50 ms` 之后的后期混响完全可由统计模型（$T_{60}$ + IACC）高效替代密集几何反射。
- **头动与个性化交互反转**：Martin & Picinali（2025, `arXiv:2510.09161v1`）揭示静态与允许转头条件下个体化 HRTF 的作用机制发生反转——证明**动态头追与个体频谱线索是正交增益维度**，缺一不可。

### 伪共识 3：“耳机重放下低频（<120–200 Hz）没有方向感，可以单声道合并省算力”
- **低频实验的适用范围。** Năstasă（2022，声学库 187，第 44、54–55 页）在高阻尼空间用不同位置的低音箱测相对定位，采用 75% 正确率判据。31.5、40、50 Hz 倍频程粉噪对应的时差估计分别约 60、77、60 µs。63.5 Hz 纯音约 158 µs。表 4 用 3.6° 相位差推算其他频率，不能把每个推算值列为独立实测。
- **频率与刺激。** [Brughera、Dunai 与 Hartmann（2013）](https://doi.org/10.1121/1.4795778) 的四人正弦实验在 700–1,000 Hz 一带测得最小时差阈值，超过 1 kHz 后阈值迅速上升。低音箱的相对定位、耳机纯音辨别、宽带声和音乐的结果须分开解释。
- **工程选择。** 保留对象和 HOA 在 200 Hz 以下的双耳时差。独立 LFE 保持非空间化。G3 在 31.5–1,500 Hz 对准备后的目标耳模检查 <20 µs 的还原误差。这个数值不能保证所有个体、频率和信号都听不出差异。

### 伪共识 4：“全对象压进 3OA HOA 就够了”且“单次测量 HpTF 直接求逆就能校平耳机”
- **HOA 低阶物理天花板**：以球头半径 $R = 0.0875\text{ m}$、$c = 343\text{ m/s}$ 计，空间混叠截止频率为：
  $$f_{\text{alias}} \le \frac{cN}{2\pi R} = N \times 624\text{ Hz}$$
  3OA 在 **`1872 Hz`** 即撞上混叠墙（`arXiv:2612.06005v1` Eq. 1）。Gumerov 等（`ID=23`, pp. 18–23）与 Zotkin 等（`ID=37`, pp. 2–5）进一步证明，在 `20 kHz`（$ka \approx 30.2\text{–}36.6$）需要 $p \approx ka + 4(ka)^{1/3} + 3$（$ka=30$ 时 $p=46$ 仍余 ~4% 截断误差）；而开放测量网格缺失底部圆锥（$\text{el} < -30^\circ\text{ to }-40^\circ$）时，未正则化 LS 矩阵条件数在 $ka=19$ 从闭合网格的 `8.56` 飙升至 **`1.66 × 10^5`**，频谱爆炸至 $\sim 10^4$。
- **HpTF 佩戴方差与测具阻抗铁律**：
  - Kohnen 等（2021, *Acta Acustica*）与 Denk 等（2018, *JAES*）实证：耳机重戴方差在 `<1 kHz` 为 `1–2 dB`、`1–6 kHz` 为 `2–3 dB`，而在 **`>10 kHz` 高达 `10–15 dB`** 的尖锐高 Q 陷波漂移。直接反转单次测量的窄谷，重新佩戴后谷变峰会形成刺耳啸叫与“塑料感”（Masiero & Fels 2011; Lindau & Brinkmann 2012; Gómez Bolaños, Mäkivirta & Pulkki 2016）。
  - Olive（2024, AES 157, `ID=14`）与 Olive & Clark（2025, AES 159, `ID=18`）证实：ITU-T **Type 4.3（B&K 5128 / Type 4620）** 与 **Type 3.3（GRAS RA0045 / 711）** 之间的耳道声阻抗差异随耳机型号而异，最大可达 **`10 dB`（`<100 Hz`）** 与 **`30 dB`（`>6 kHz`）**。
  - **纯 Diffuse-Field 目标曲线在盲测中垫底**（`ID=14`, pp. 4–7：纯 DF 得分仅 **`17.96`**，远低于 `SoundGuys = 65.97`、`Har2019 = 65.69`、`DFMod = 56.75`，Friedman $Q(4)=269.35, p<0.0001$）。但听众偏好存在显著两类分化：`Class 1`（`72%`，较年轻 $M=28.8\text{ yr}$）偏好 `Har2019`/`SoundGuys`；`Class 2`（`28%`，偏成熟 $M=39.3\text{ yr}$，年龄预测准确率 `94%`）显著偏好 **`DFMod`**（5128 DF `+6.4 dB @ 125 Hz` 低架 `−1.4 dB @ 2.5 kHz` 高架）。
  - **超前相位求逆致前振铃**：`DRC` 专著（`ID=5`, pp. 13, 19–20）证明对非最小相位 HpTF/房间响应做超前相位（excess-phase）求逆会产生清晰可闻的**瞬态前振铃（pre-echo）**，必须采用 **Hilbert 同态最小相位分解（FFT $\ge 8\times$ 窗长）**。

### 伪共识 5：“把深度学习模型塞进实时音频回调即可端到端解决个性化与上采样”
- **感知目标与数值 LSD 失配**：Meta Reality Labs（Zhang et al., 2025, WASPAA, `arXiv:2507.02815v1`）指出，绝大多数 ML 个性化模型优化的是频谱欧氏距离（LSD）而非人类听觉感知距离；Poole & Picinali（2026, `arXiv:2608.16722v1`）亦证实数值 LSD 误差空间分布（低后方）与行为定位误差（中线前后）完全脱节；LAP24 Task 1（Daugintis et al., 2025, *IEEE OJSP*）更揭示未经标准化的跨库训练会让神经网络学到“实验室/麦克风指纹”而非人体声学。
- **神经算子的正确工程定位**：
  - `NIIRF`（Masuyama et al., 2024, ICASSP, `arXiv:2402.17907v1`）输出 1 阶 LFS + $K=32$ 串联 peaking IIR + 1 阶 HFS 系数（LoRA 4,808 参数适配 10–100 方向达 `4.3–3.5 dB` LSD）；`RANF`（Masuyama et al., 2025, LAP24 Task 2 冠军核心）虽擅长极稀疏 3–5 点，但测试期需 500 epoch 反传（`8.7–207.2 s`）。
  - **SPARO 神经算子**（Krishnan, Zhang, Duraiswami & Brown — UMD/Dolby, Oct 2026, `arXiv:2610.20400v1`）仅 1.73M 参数，在 SONICOM LAP24 基准上实现全面领先：
    - $M=3/5/19/100$ 方向：LSD **`4.1 / 4.1 / 3.1 / 2.3 dB`**（对比 RANF `4.4/4.6/3.6/3.0 dB`、IOA3D `5.0/5.3/3.6/2.8 dB`、NN `8.7/8.3/5.4/3.4 dB`）；ILD **`1.1 / 1.0 / 0.6 / 0.4 dB`**；ITD **`20.8 / 19.0 / 14.0 / 10.4 µs`**。
    - 793 方向完整重建仅耗时 **`12 ms`（无 TTO）** / **`0.56–0.59 s`（20 步 TTO）**，较 RANF 提速 **15–373×**（注：A6000 GPU 实测，Windows 无独显 CPU 基准待测）。
- **工程裁决**：SPARO/NIIRF 等神经算子的唯一正确位置是**离线或加载期一次性把稀疏 `.sofa` 重建并烘焙为紧凑 LUT / 最小相位 FIR / IIR 滤波器组**；**严禁在实时音频回调线程内运行任何神经网络推理**。

---

## 4. 学术前沿双耳 DSP 算法谱系综述

1. **线性球谐（SH/HOA）双耳解码演进**：
   - `LS` → `SH-DFEQ`（Ben-Hur et al., 2017, *JASA* 推导截断高频滚降与谱均衡）→ `SH Tapering`（Hold et al., 2019, ICASSP）→ **`TA + 漫射场协方差约束`**（Zaunschirm, Schörkhuber & Höldrich, 2018, *JASA* 频变时间对齐降阶 + 协方差约束抑染色）→ **`MagLS`**（Schörkhuber, Zaunschirm & Höldrich, 2018, DAGA：$f_{\text{alias}}$ 以下复数 LS 保 ITD，以上仅拟合幅度谱）→ **耳对齐与双边 Ambisonics**（Ben-Hur, Alon, Mehra & Rafaely, 2019 & 2021, *TASLP*）→ **`BiMagLS`**（Engel, Goodman & Picinali, 2021 DAGA & 2022 *Acta Acustica*：双边 Ambisonics + MagLS，1–44 阶全面评估）→ **`eMagLS`**（Deppisch, Helmholz & Ahrens, 2021 I3DA；Helmholz et al., 2023 DAGA：面向实际 SMA/EMA 球/赤道传声器阵列的端到端优化）。
2. **参数化与协方差域渲染（DirAC / COMPASS / HO-SIRR）**：
   - 协方差域框架（Vilkamo, Bäckström & Kuntz, 2013, *JAES*）、扇区化 HO-DirAC（Politis, Vilkamo & Pulkki, 2015, *JSTSP*; 2017, WASPAA; 压缩评估 Hold et al., 2024, *TASLP*）、面向各向异性环境的 **COMPASS**（Politis, Tervo & Pulkki, 2018, ICASSP）及 **HO-SIRR**（McCormack et al., 2020, *JAES*; 2022, *TASLP*）证实专用漫射流对空间感的关键作用。但 STFT 时频分解带来窗口延迟与瞬态拖尾——**对 Merula 已掌握精确 3D 坐标的离散对象绝不做盲目 DoA 估计，参数化方法仅适用于无元数据混音或盲 HOA 场**。
3. **稀疏上采样、相位解耦与近场补偿**：
   - **最小相位 + 纯 ITD**：Kulkarni, Isabelle & Colburn（1999, *JASA*）奠定相位不敏感基线；Kuhn（1977, *JASA*）球头衍射模型与 Aaronson & Hartmann（2014, *JASA*）6 分区修正量化 Woodworth 误差；Laakso et al.（1996, *IEEE SPM*）分数延迟滤波支持无咔哒连续 ITD 插值。
   - **SUpDEq & MC-TA**：Pörschmann, Arend & Brinkmann（2019, *TASLP*）利用刚球传递函数（STF）方向谱除剥离空间复杂度实现稀疏上采样（如 38→2702 点）；Arend et al.（2021, *JAES*; 2023, *TASLP*, `arXiv:2303.09966`）提出 **MC-TA** 补齐对侧耳高频幅度插值失真。
   - **近场物理（`< 1 m`）**：Brungart & Rabinowitz（1999, *JASA* I/II）证明 $<1\text{ m}$ 时侧向声源低频/宽带 ILD 剧增而 ITD 稳健；NFC-HOA（Daniel, 2003）与刚球散射 **DVF**（Kan, Jin & van Schaik, 2009, *JASA*）证实显著优于纯增益衰减；**Spagnol, Tavazzi & Avanzini（2017, *Appl. Acoust.*）**将 DVF 压缩为低阶参数化滤波器（已获 SAF `saf_utility_dvf.h` 工程验证）。
4. **混合动态房间与 OBR 感知调优**：
   - 镜像声源法 ISM（Allen & Berkley, 1979）高阶复杂度爆炸；**Scattering Delay Network（SDN）**（De Sena et al., 2015, *TASLP*, `arXiv:1502.05751`）实现精确一阶反射 + 物理墙面吸声，算力比 ISM 低 1–2 个数量级。
   - 后期混响前沿：**可微优化微型无染色 FDN**（Dal Santo et al., 2025, *EURASIP J. ASMP*, `arXiv:2402.11216`）仅用 **4 条延迟线** 即可抑制金属染色；**Dark Velvet Noise（DVN）**（Fagerström et al., 2024, `arXiv:2403.20090`）拟合任意非指数衰变（平均 $T_{60}$ 误差 4%、最大 8%）；**Common-Slope**（Götz et al., 2023, *TASLP*）压缩耦合空间多指数衰变。
   - **Google/AOM OBR 调优实证**（Sochaczewska et al., Dec 2026, `arXiv:2612.06005v1`）：将 BRIR 拆分为 `anechoic / specular / diffuse`；N=17 试点显示 DRR 偏好呈双模态（无响或仿真房 `9.2 dB` / 实测房 `13.9 dB`）；提出半高斯**球面方向衰减**（Eq. 2）保护正前方对白干声 DRR；N=16 ABX 显示 3OA vs 7OA 可辨别（80.5%, $p<.001$，soundscape 62.5% 不显著 $p=.11$），但 N=14 AB 偏好无整体偏向（7OA 50.4%, $p=.95$，仅 Drama 显著偏 7OA 79%, $p=.03$）；主实验（N=39）证实 **Spectral Entropy（SE）** 最稳定预测 Timbral Balance。
5. **Windows 低延迟头部追踪生态**：
   - 3DoF 旋转总系统延迟（SL）感知阈值约 **`~100 ms`** 量级（Werner et al., 2021 援引 Lindau，叠加视觉锚点或 6DoF 平移时进一步收紧）。
   - **最优路径（免驱 USB-IMU）**：`mpollow/CCTrack`（QT Py SAMD21 + BNO085：**~400 Hz USB-CDC COBS/CRC 四元数流** + USB-MIDI）、`notam02/Teensy-Head-Tracker`（14-bit USB-MIDI）、`ThatMightyGuy/bno08x_hatire_headtracker`（~375 Hz，同时指出 OpenTrack discussion #2100 存在桥接抖动问题）、Supperware Head Tracker（64-bit Bridgehead OSC 桥接）。
   - **兼容与兜底路径**：`OpenTrack 2026.1.0`（2025-12-31，UDP `4242`）；`MediaPipe Face Landmarker`（4×4 摄像头面部变换矩阵，延迟与光照稳定性弱于 IMU）；AirPods Windows 方案（`FIocker/aap-head-tracker` 与纯 Rust `StarNumber12046/airpods-head-track`）强依赖第三方 **MagicAAP 内核驱动** 读 PSM `0x1001` `devmotion6`（仅实测确认 AirPods Max 2 / A3454 ~50 Hz），故只宜列为实验兼容层。

---

## 5. SOFA 数据与代码的许可记录

本节保留初版许可调查及后续勘误。各表用于工程筛选，不构成对具体版本、镜像、预烘焙核、测量数据和模型的整体分发许可。纳入产品时分别核对文件头、原始包、依赖特征、署名、NOTICE 及专利条款。

### 5.1 开放 SOFA HRTF 数据集许可裁决表

| 数据集 | 实核规模与内容 | 核验许可证（来源） | Merula (Apache-2.0) 裁决 |
|---|---|---|---|
| **SADIE II** v2-2 | D1 KU100、D2 KEMAR、H3–H20 真人，含 HRIR 与其他测量资产 | [DataCite 版本记录](https://api.datacite.org/dois/10.5281/zenodo.12092466) 标为 Apache-2.0 | 真人默认档候选。旧镜像存在非商用许可，须核对版本与文件，见 §7.4。 |
| **HUTUBS** (2019) | 96 主体记录，含人工头和重复参与者 | CC BY 4.0（DataCite） | 可选扩展，须署名。联合建树前核对许可、测量坐标、重复主体和网格差异。 |
| **IRCAM LISTEN** (2002–2003) | 50 主体，324 m³ 消声室，DTF/raw/SOS | **CC BY 4.0** (SONICOM #78) | **✅ 可作可选扩展下载库**（须署名） |
| **IRCAM BiLi** (2014–2017) | 56 主体，原始 HRTF/DTF/`SimpleFreeFieldSOS` | **CC BY 4.0** (SONICOM #70；内置条款要求商用书面通知) | **✅ 可作可选扩展下载库**（商用须履行通知/署名） |
| **CIPIC** (2001) | 45 主体，1250 方向，含人体测量表 | **Custom UC Regents**（辟谣：允许商用，非 NC；非 OSI，须保留声明且商用请求书面致谢） | **⚠️ 仅作可选外部下载源** |
| **SONICOM Extended** (2021–2026) | 300 实测 + 200 Mesh2HRTF 合成；793 点；44.1/48 kHz + HD650 HpEQ | **❌ 严重冲突**：`arXiv:2507.05053v2` §3.1 写 **MIT**，但 `ecosystem.sonicom.eu` (#3/#17/#20/#94) 均写 **All rights reserved**；CrushFTP 无原始直链 LICENSE | **❌ 禁止随包分发**（待上游明确 LICENSE 前仅限用户自行导入） |
| **KU100 (TH Köln)** | 球面远场/近场 KU100 HRIR (`zenodo.3928296/3928297`) | **⚠️ 上游冲突**：Zenodo 为 CC BY 3.0/4.0，但 SONICOM #108 镜像标 **CC BY-SA 4.0** | **⚠️ 直接用 SADIE II D1 (Apache-2.0) 替代**，勿用 SA 镜像 |
| **ARI (ÖAW)** | >250 听者，blocked-ear-canal 对数扫频 | **CC BY-SA 4.0** (SONICOM #14/#16/#18) | **❌ 禁止随包内置**（ShareAlike 对打包衍生数据表有传染风险；仅支持用户外部加载） |
| **FABIAN** (2016–2017) | 11 种 HATO 头躯角 + 34 款耳机 HpIR | **CC BY-NC-SA 4.0** (DataCite & SONICOM #101/#103) | **❌ 严禁内置**（Non-Commercial + ShareAlike） |

### 5.2 开源 SDK 与 DSP 代码库许可裁决表

| 库 / 项目 | 核验版本 | 核验许可证 | Merula (`modules/binaural-renderer`) 裁决 |
|---|---|---|---|
| `rustfft` / `realfft` / `sofar` / `fft-convolver` / `rubato` / `wide` / `pulp` / `fearless_simd` | `6.4.1` / `3.5.1` / `0.4.2` / `0.4.0` / `5.1.1` / `1.8.0` / `0.22.3` / `1.4.0` | `MIT` / `Apache-2.0` / `Zlib` | **✅ 允许直接作为纯 Rust 依赖**（配合锁定版本号与 `rtsan` 门控） |
| `AutoEq` | `v4.0.0` | MIT（程序代码） | 可参考优化规则和导入格式。测量数据、目标曲线和具体耳机预设需单独审查。 |
| `Steam Audio` / `EBU libear` / `EBU BEAR` / `VISR` / `SAF 核心` / `libmysofa` | `v4.8.1` / `v0.0.1-pre` / `v1.3.4` / `r552` | `Apache-2.0` / `ISC` / `BSD-3-Clause` | **✅ 协议兼容**（但优先纯 Rust 洁净室实现以消除 C++/BLAS/AES69-2015 债务；**严禁**开启 SAF `saf_tracker`/`saf_hades` GPLv2 或 FFTW） |
| `AOMediaCodec/roar` | `v1.2.1` 调研版本 | BSD-3-Clause-Clear 与 AOM Patent License 1.0 | OBR 仅作离线基线。若要复用资产，须评估专利条款及核来源，见 §7.4。 |
| `OpenAL Soft` / `3DTI AudioToolkit` | `v1.25.2` / `M20231102` | LGPL-2.0+ / LGPL-3.0 | 双耳核心只参考公开算法，禁止复制源码或链接这些实现。 |
| `SPARTA` / `IEM Plug-in Suite` / `Spatial-Audio-Metrics (SAM)` / `Mesh2HRTF` / `SAF tracker & hades` / `Meta XR Audio SDK` | `v1.8.2` / `v1.16.0` / `v1.3.0` | `GPL-3.0` / `EUPL v1.2` / `GPLv2` / 专有许可 | **❌ 绝对禁止静态链接、动态绑定或 vendoring**（仅可研读公开发表论文） |

---

## 6. 标准、论文与本地资料摘记

下列摘记来自初版声学调研，以 `ID=<N>` 对应 §8.4。标准条款、实验阈值与工程选取的验收值用途不同。实际协议、测点与阈值见[架构 §3–7](./ARCHITECTURE.md)。

1. **ISO/IEC 23008-3:2022 MPEG-H 3D Audio（`ID=27`）**：
   - **球谐归一化边界**（p. 108 & Annex F.1.1/F.1.3, PDF pp. 797, 799）：`AmbiX` / `ADM HOA`（ITU-R BS.2076）/ `IAMF` 默认采用 **ACN + SN3D**，而 MPEG-H 采用无 Condon-Shortley 相位 $(-1)^m$ 的 **N3D**（倾角 $\theta = \frac{\pi}{2} - \theta_{\text{el}}$），两者在入站边界必须显式换算：
     $$S_n^m(\theta,\phi)=\sqrt{(2n+1)\frac{(n-|m|)!}{(n+|m|)!}}\,P_{n,|m|}(\cos\theta)\,\mathrm{trg}_m(\phi), \quad c_{nm}^{\text{N3D}} = \sqrt{2n+1}\,c_{nm}^{\text{SN3D}}$$
   - **3DoF 旋转与近场滤波**（Annex I pp. 858–859, Clause 12.4.3.4 pp. 474–475）：对象矢量采用内禀 `z-x-y` YPR 旋转 $T_{\text{rot}}=T_z(\alpha_{\text{yaw}})T_x(-\theta_{\text{pitch}})T_y(-\beta_{\text{roll}})$，SH 旋转在每个阶数 $n$ 子空间独立进行（`ID=23` p. 30）；NFC-HOA 径向滤波器 $d_n(k)=\frac{h_0^{(2)}(kr_s)\,h_n^{(2)}(kr_{\text{NFC}})}{h_n^{(2)}(kr_s)\,h_0^{(2)}(kr_{\text{NFC}})}$ 仅在 $r_{\max} < r_{\text{NFC}}$ 时激活。
   - **双耳渲染器双范式与零延迟分块**（Clause 13, pp. 478–512 & Annex H, pp. 853–857）：
     - 64 带复数 QMF 域渲染器（Clause 13.2）将频带切分为 VOFF（变阶早反射）+ SFR（稀疏频域晚混响，含逐带 ICC 校正与能量均衡）+ 高频 QTDL（单抽头复时延捕获 HF ITD/ILD），但 QMF 分析/合成引入 `320 + 257 = 577` 采样固定延迟（Table 1, p. 22）。
     - 时域带限 DFT 分块渲染器（Clause 13.3）自动按 `-50 dB` 起始裁剪、`−15 dB` 直达段与 `−19 dB` 漫射段切分并共享单组平均漫射尾部（**关键标准纠偏**：p. 507 正文写取 `minimum` 起始延迟，但印刷公式误作 $\max_{k,l}[d_{k,l}]$，Merula 必须取 **`min`** 以完整保留最早到达时刻与 ITD！）；**Annex H（Tables H.1–H.2）** 证明把直达块进一步均匀切分为等于块长 $N_{\text{block}}$ 的分区，可实现比特精确的 **零额外算法延迟**。
   - **去相关器与链路顺序**（Annex J/K pp. 860–862, Clause 6.4.6 p. 238, Clause 13.2.3.2 p. 486, Clause 27.1.2 p. 722）：去相关 FIR 延迟下限 $\delta_{\min}\ge 5\text{ ms}$（$<1500\text{ Hz}$ 上限 $\min(50 T_b, 100\text{ ms})$，$>1500\text{ Hz}$ 范围 $[10 T_b, 50\text{ ms}]$），**瞬态必须在进入去相关前分离并干声回加**以防涂抹；LFE 排除在方向 BRIR 卷积之外（$N_{\text{BRIR}} = 2K_{\text{ch}} - 2K_{\text{LFE}}$）且 `ITU-R BS.1770-5` 权重为 `0`；响度/限幅（`DRC-2`）置于双耳渲染之后。
2. **SH 截断界与开放网格病态正则化（`ID=23` Gumerov et al. 2009 & `ID=37` Zotkin et al. 2009）**：
   - 空间奈奎斯特要求 $L_q \ge p^2$ 采样方向，渐近截断误差界 $|\epsilon_p(kr)| < \sum_{n=p}^\infty (2n+1)j_n(ka)$，$p \approx ka + 4(ka)^{1/3} + 3$；有限距离外推（$R > 2a$）满足 $H_n^m(R)=\frac{ik}{4\pi} i^n h_n(kR) H_n^{(\text{pw})m}$；对缺失底部圆锥的真实 HRTF 网格必须施加 **Tikhonov（L-curve $\lambda$）或 TSVD（保留 ~90% 奇异模态）正则化**，可将全球面重建误差控制在 5% 以内。
3. **低频定位与刺激依赖。** Năstasă 的 31.5–100 Hz 相对定位结果支持保留低频方向线索。G3 的检测频率和误差预算另由项目定义，见 §3 伪共识 3。
4. **耳机目标曲线、测具声阻抗与失真可闻度层级（`ID=14` Olive 2024、`ID=18` Olive & Clark 2025、`ID=15` Temme et al. 2014）**：
   - Temme 等（2014，声学库 15，第 12 页）比较五副频响均衡后的耳机，传统失真指标对该组音乐偏好的预测能力有限。不能把单频 THD 直接换算成听者偏好。
   - `B&K 5128` vs `GRAS 45CA-10` 存在最高 `10 dB (<100 Hz)` / `30 dB (>6 kHz)` 阻抗差异；HpTF 校准须采用 **5 次摘戴平均 + `1/2` 倍频程平滑 + 正则最小相位逆滤波**（`ID=18`）；目标曲线须开放 `DFMod` ↔ `Harman 2019` 低/高架微调（`ID=14`）。
5. **哈斯效应、梳状滤波与最小相位防前振铃（`ID=12` Toole 4th Ed. 2025 & `ID=5` *DRC*）**：
   - 优先效应窗口：`0–1.0 ms` 求和定位；`1–30 ms`（语音）优先融合（反射声并非被掩蔽，而是贡献响度、活力与声像展宽）；`>30 ms` 或反射声高于直达声则分裂为回声（`ID=12`, pp. 185–187）。
   - **电学/单声道梳状滤波**（未对齐 HRIR 相加或单声道延迟叠加）因将相同陷波同时烙印在双耳上，音色染色远恶劣于真实多角度声学反射（`ID=12`, pp. 193, 204–205）；切勿对非最小相位的 `~2 kHz` 幻象中置陷波做 EQ 强拉（p. 408）。
   - `DRC`（`ID=5`, pp. 8, 13, 19–20, 26, 29）：HpTF 与房间脉冲为非最小相位，逆滤波必须通过 **`FFT ≥ 8× 窗长` 的 Hilbert 同态分解** 仅反演最小相位成分（配合 `-6` 至 `-20 dB` 陷波限幅），严格杜绝瞬态前振铃（pre-echo）。

---

## 7. 已纠偏的易混淆项、冲突披露与未覆盖缺口

### 7.1 已纠偏的常见行业/检索混淆项
1. **BiMagLS vs eMagLS 混淆纠偏**：**BiMagLS** 系 **Isaac Engel, Dan F. M. Goodman & Lorenzo Picinali** 提出（DAGA 2021 & *Acta Acustica* 2022, 6:4, DOI `10.1051/aacus/2021055`，非 `2021053`）；**Deppisch, Helmholz & Ahrens (2021)** 提出的是面向实际球/赤道传声器阵列的 **eMagLS**（I3DA 2021, DOI `10.1109/I3DA48870.2021.9610864`）。
2. **作者、DOI 与 URL 纠偏**：
   - Ben-Hur, Alon, Mehra & Rafaely (2021, *TASLP*, `10.1109/TASLP.2021.3055038`) 作者不含 Fabian Brinkmann；
   - Schörkhuber et al. (DAGA 2018) 有效 PDF 链接为 `000301.pdf`（非 404 的 `040339.pdf`）；
   - Ben-Hur et al. (2017) 正确 DOI 为 `10.1121/1.4983652`；McCormack et al. (2020 HO-SIRR) 为 `10.17743/jaes.2020.0026`；Arend et al. (2023 MC-TA) 为 `10.1109/TASLP.2023.3313908`；Biswas & Jiang (ICASSP 2025) 为 `arXiv:2409.10210`（非 `2410.10210`）；
   - 无效 DOI `10.22032/dbt.57596`（404）及误指 `eprints.hud.ac.uk/id/eprint/34689/`（实为 Gribben 2018 博士论文）均已剔除。
3. **开源项目许可与仓库纠偏**：`3DTI AudioToolkit` 实核为 **`LGPL-3.0`**（非 GPLv3）；`CIPIC` 允许商用（非 NC）；`Resonance Audio` 正确仓库为 `resonance-audio/resonance-audio`（已归档）；`VISR` 正确仓库为 `s3a-spatialaudio/VISR` 且为 **`ISC`**；初版记录的 crates.io 版本为 `rubato 5.1.1`、`firewheel 0.15.0`（非旧摘要所列旧版）。

### 7.2 显式冲突披露（均已留痕，未擅自拍板）
1. **SONICOM Extended 数据集许可冲突**：`arXiv:2507.05053v2` §3.1 声明 **MIT**，但官方目录 `ecosystem.sonicom.eu`（#3/#17/#20/#94）全部标明 **`Rights: All rights reserved`**，官方 CrushFTP 站点（`transfer.ic.ac.uk:9090`）为 JS SPA 无法直取 `LICENSE` 文件。**裁决**：未获上游明确调和前禁止随 Merula 安装包分发。
2. **`arXiv:2612.06005v1`（OBR 调优预印本）内部自相矛盾**：§5.1 统计检验明确报告 7.1.4 下 3OA vs 7OA 无整体偏好（7OA 50.4%, $p=.95$），且唯一显著样本为 **Drama 偏好 7OA（79%, Holm-corrected $p=.03$）**；但紧随其后的段落与 §6 却空口称存在一个偏好 3OA 的样本且未给出样本名与 $p$ 值。**裁决**：仅采信 §5.1 显式统计结果，未采信 §6 矛盾表述。
3. **KU100 (TH Köln) 镜像许可冲突**：Zenodo 原源（`3928296/3928297`）标 `CC BY 3.0/4.0`，而 SONICOM #108 镜像标 `CC BY-SA 4.0`。**裁决**：采用 SADIE II D1（`Apache-2.0`）替代。
4. **`ISO/IEC 23008-3:2022` p. 507 印刷矛盾**：正文描述 `bsDelay` 取所有 BRIR 对的 `minimum` 起始延迟，但公式印成 $\max_{k,l}[d_{k,l}]$。**裁决**：Merula 严格取 `min` 以保护最早到达 ITD。

### 7.3 未覆盖与访问受限缺口
- **Dolby Support Salesforce SPA**：`Renderer v5.5/v5.5.1`、`v5.2→v5.3` 全通回退、`Binaural Render Mode` 正文及 `Dolby Access` 消费端 PHRTF 于 `2025-07-01` 停服公告均为需 JS 渲染的 Aura SPA 壳，未做无 JS 正文抽取；AC-4 白皮书与 ETSI PDF 未在本地逐页解析码率表。
- **反爬 403 / 付费墙 / TLS 阻断**：AES E-Library（Masiero & Fels 2011、Lindau & Brinkmann 2012、Olive & Clark 2025 原页、Pulkki 2007、Daniel 2003、Vilkamo 2013、Reardon 2018、Bauer 1961 等）、SourceForge（Equalizer APO / HeSuVi 主页）、Reddit (`r/oratory1990`)、EDP Sciences 全文、Zenodo 网页及 `DAFx24_paper_63.pdf`（TLS EOF）均受阻，未从受限页面编造未读表格或精确 MUSHRA 分数；Tidal 下线 360RA 公告 403；`ISO/IEC 23090-34` 参考软件精确发布日期未在 ISO 官网直核。
- **待实测工程缺口**：商业闭环渲染器（Windows Sonic / Dolby Atmos / Apple AirPods）的精确毫秒级运动到声音延迟、Steam Audio vs `sofar` vs `fft-convolver` 同机 `criterion` 吞吐基准、以及 **SPARO** 在无独显 Windows 笔记本 CPU 上的推理耗时与 ONNX 体积，均留待工程阶段实测验证。

### 7.4 后续核对与 P0–P3 的依据

以下勘误与[审计 §4.1–4.5、§6](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md)一起使用。原调研中的算法候选保留作历史对照。当前阶段只按[架构 §7–8](./ARCHITECTURE.md)和[交接 §1.2、§4](./FOUNDATION-HANDOFF.md)取证。

| 阶段 | 从研究到规格的调整 | 仍需独立证据 |
|---|---|---|
| P0 · Loop 4 | 本机 Windows SDK 10.0.26100.0 `um/SpatialAudioClient.h` 的位 13–16 为四个底部声道，位 17 是 `BackCenter`。额外立体声与五个仅 PCM 位置不能混入这五位。旧 Croksor 有四通道 WAV 矩阵。P0 要保持对称、LFE 旁路、静态标定与 20 ms 等功率模式切换。 | T1–T9、导出集合、配置失败恢复、热栈、旧路径和完整 CI。单一合成脉冲、初始化零数组、枚举名称或锁文件均不能代替端到端证据。 |
| P1 · Loop 1 | 升级到纯 Rust NetCDF-4/HDF5、分离共同延迟与耳间差、Delaunay、三阶 Thiran、一阶 Spagnol 高架、MagLS-PC 与双边 BiMagLS、正则协方差、SH 旋转。A↔B 换路 32–64 ms，滞回 ≥50 ms。 | `netcdf-reader 0.13.1` 在 `1.97.1-x86_64-pc-windows-gnullvm` 的锁定离线构建、真实带压缩与全局属性的 3D/4D 文件、三种采样率、G1–G5、单核数据、火焰图和 L1/L2 缓存。 |
| P2 · Loop 2 | 早反射 0–50 ms，晚尾升级为 8–16 线、四级散射 FDN 加双耳 DVN。BRIR 的 64/512/4096 分块在头块间分摊。姿态在 480 帧内按 4 × 120 帧刷新。 | G6–G8、长尾块耗时、真实 Windows 11 端点状态、真机 USB-CDC IMU 到 WASAPI Exclusive 128 帧及 ASIO 运动时延。 |
| P3 · Loop 3 | L0 在 6–8 kHz 平滑过渡，L1 五次摘戴及正则最小相位逆。选耳缩至 6–8 轮。Binaspect 加 −35 dBFS 能量门限并向 10 Hz WebSocket 提供真实诊断。 | G5 校准、G7 回归、G9、数据可分发性、跨库联合聚类、双语可访问性和受控听评。 |

**SOFA 约定和兼容扩展。** 按 [SimpleFreeFieldHRIR](https://www.sofaconventions.org/mediawiki/index.php/SimpleFreeFieldHRIR)、[SingleRoomMIMOSRIR](https://www.sofaconventions.org/mediawiki/index.php/SingleRoomMIMOSRIR)、[通用 SOFA 数据类型](https://www.sofaconventions.org/mediawiki/index.php/SOFA_specifications)及[旧 MultiSpeakerBRIR](https://www.sofaconventions.org/mediawiki/index.php/MultiSpeakerBRIR) 的表格区分。M 表示测量，R 表示接收器，N 表示采样点，E 表示发射器，I 为单例。形状相同也必须按轴名和约定识别。

| 约定 | `Data.IR` | `Data.Delay` | 处理要求 |
|---|---|---|---|
| SimpleFreeFieldHRIR | MRN | IR / MR | 审计建议额外兼容的 `I×1`、`M×1` 属于单值广播扩展。 |
| SingleRoomMIMOSRIR v1.0 | MRNE | IRI / MRI / MRE | 保留发射器轴。采样率可按 I 或 M 提供。 |
| 通用 FIR-E 及旧 FIRE 的部分约定 | MREN | IRE / MRE | 兼容该布局需显式识别并转换。支持此维度顺序不等于支持全部旧约定。 |

**SADIE 版本与许可。** [SADIE II v2-2](https://doi.org/10.5281/zenodo.12092466) 的 DataCite 记录标明 Apache-2.0。旧 SOFA 镜像中的 [H3 文件](https://sofacoustics.org/data/database/sadie/H3_48K_24bit_256tap_FIR_SOFA.sofa)（SHA-256 `e0ca2a7d3a345b6d5e4513f09fc4b71bebe2235aff93f7b27a716a0d5a3772fd`）内嵌 `Non-Commercial Licence`。该文件不得按 v2-2 授权随包分发或制作分发用派生核。此次复核 York 网页返回 403，版本依据使用 DataCite 记录。HUTUBS、FABIAN、ClubFritz 等示例按文件实际约定记录，数据集名称不能证明存在合规的 4D 样本。

**设备接口。** 本机 Windows SDK 头文件可确认 `ISpatialAudioClient::IsSpatialAudioStreamAvailable(REFIID streamUuid, const PROPVARIANT *auxiliaryInfo)`。它查询流可用性。检测重复空间化仍需读取目标端点的 `ActiveSpatialAudioFormat`，订阅 `ConfigurationChanged`，用 `GetMaxDynamicObjectCount` 交叉核对。关闭时返回空字符串还是全零 GUID、三种启用格式的实际标识和事件时序需在实体端点记录。Supperware Bridgehead 的 `Profiles.txt` 默认 OSC 路径仍须核对安装包，不能从端口示例推断。

**论文和实现边界。**

- Masiero & Fels (2011) 的默认 $k$ 和 Gómez Bolaños 等 (2016) 的正则化精确系数仍需核对原文。实现应公开实际参数、适用条件和误差，避免把试调值写作原文常数。
- García (AES 2002)、Fagerström 等 (DAFx24)、Hold 等 (2023)、EBU Tech 3396、Vilkamo 等 (2013)、DAGA 2018/2021 的公式、归档或完整正文仍有未取得部分。可从作者代码交叉核对工程做法，但需区别论文原文、参考实现与本项目的独立实现。
- `AOMediaCodec/roar` 的离线 Rice 核生成流程未核实。复用前另行评估 AOM Patent License 1.0 §1.2.1 / §1.3。`rustyhdf5`、`ScatteringDelayNetwork`、`rt-fft-convolver`、`drc-fir` 的未审查部分，商业 Crossfeed 极零点、Linkwitz/Meier 元件、`libbs2b` 原始许可和 Binaspect `azimuth_map` 的实现位置均不作既定依据。
- 目标机吞吐、耳机校准、真人匹配与主观听感须分别验证。P1–P3 发布前的 ITU-R BS.1116-3 和 BS.1534-3/MUSHRA 评测需要真实听者、校准与统计记录。厂商数据及合成离线检查只能说明各自覆盖的部分。

---

### 7.5 P1 的实测输入与工程选择

前述算法、签名和算力推算记录调研当时的方案。P1 对照[架构 §3.2–3.3](./ARCHITECTURE.md)和[工程交接](./FOUNDATION-HANDOFF.md)实现。下列工程选择和[复测记录](./VALIDATION.md)区分实测、建模假设和后续工作。

**默认耳模。** 在 SADIE II v2-2 的 18 名受试者中，取按 0.1° 匹配得到的 2,114 个共同实测方向，以球面 Voronoi 面积加权。比较 200–1,500 Hz 互相关时差、宽带左右能量比及两耳 700 Hz–18 kHz 的 28 带归一化 ERB 功率谱。三类受试者间距离各除以 153 对距离的中位数，再取均方根。对另外 17 人的平均距离，H7 为 0.9361，H3 为 0.9478。若改用低频相位斜率排序，H3 居首而 H7 排第四。选 H7 是为提供可复现的通用起点，个人定位和偏好仍需 P3 单独验证。

**来源。** 内置文件为 [H7 原始 SOFA](../../modules/binaural-renderer/data/NOTICE-SADIE.md)，由固定版本镜像取得，核对了独立原始文件摘要和文件内 Apache-2.0 声明。未能直接核对 Zenodo ZIP 全包。18 人文件中的耳坐标均为 ±0.09 m，不能据此断言每个人实际头径相同。HUTUBS pp2 的接收点为 ±0.75 m，保留可判断的耳序，头半径采用 87.5 mm 假设。另用 [WDR 实测房间](https://sofacoustics.org/data/sofatoolbox_test/BRIR_CR1_KU_MICS_L.sofa) 验证 MRNE 布局和长响应。后两项只作本地兼容性试验。

**相位与动态交接。** 低阶球谐的幅度拟合和漫射场协方差无法唯一确定每个方向的双耳相位。有限长度的解码滤波器也会改变相位。P1 以实际量化后的 FIR 计算共享低频补偿，并分开记录传输原点、低频耳间差和随频率变化的声学群延迟。同源信号交接须考虑相关项。即使静态插值没有凹陷，过渡中的滤波器也可能在末端继续输出旧样点。用正弦和余弦两次驱动同一场景，逐样本合成复响应，比较 1 ms 滑动功率和两个稳态端点。实际复测发现，2–3.5 kHz 的局部修正也可能在远处的高频窄谷产生明显影响。为此，额外测量使用每个输入采样的实际权重，覆盖旧信号的尾音。预筛查和实际重放均保留弱耳，以较弱稳态端点计算额外衰减，另以较强端点计算上冲。报告最坏频率及端点的绝对电平，避免将深谷附近的大相对变化误作整段节目的响度变化。H7 的 25 Hz 全频离散网格之外，局部再加密到 5 Hz 和 0.25 Hz 后，部分极小值仍可跨过两条相邻谱线。在插值方向，顶点滤波器均为最小相位也无法保证它们的加权和仍为最小相位。对 832 个非顶点姿态另做 5 Hz 扫描，检验两端都很弱和相邻零点交叠的情况。当六阶差分也不能确定相位方向时，用实际 FIR 的导数在谷底附近复核。G4 按 [Glasberg 与 Moore（1990）](https://doi.org/10.1016/0378-5955(90)90170-T) 的等效矩形带宽，逐耳计算 1 ms 窗内每个频带的平均线性功率。使用 38 个相互重叠的 1 ERB 频带，按较弱静态端的频带功率设 1.5 dB 额外衰减上限。单音谷深及频带上冲连同绝对电平另报。听觉带宽来自文献，重叠密度、时间窗与 1.5 dB 属于工程选择，不能推导单音听阈。全网预筛、真实输出与局部诊断各自给出测量范围。详见[测量程序](../../modules/binaural-renderer/examples/measure_motion.rs)和[验证记录](./VALIDATION.md)。

**实际处理顺序。** 3D HRIR 和 4D 房间文件按命名轴读取。先在加载线程把采样和延迟统一到 48 kHz，直达和声场共享同一耳模。对比方案中投影后再重采样、更换耳机测量及完整房间卷积不计入本阶段。动态换路采用 60 ms 的五次角曲线，两路在同源相干条件下归一化。局部相位延续按方向和耳计算，交越以上以频率比的三次幂衰减。校正仅作用于过渡，不把稳态测量中的耳廓谷全部填平。

**平台边界。** 扬声器使用 ROAR 1.2.1 的七层 OLR 适配，保留现有许可和对应源代码。双耳核心接收已解码的 0–4 阶 ACN/SN3D，和同帧床及点对象一起处理。原有 DLL 流程与离线元素对照分开记录。完整 IAMF 解码、跟踪硬件和主观定位实验仍需各自的输入与验证。

### 7.6 工程门槛复核

本次复核区分三类证据。独立算术参考能查错耳、串路、相位符号和错误状态。听觉模型帮助确定比较带宽与时间范围。听者能否辨别差异须在规定的重放条件下验证。适用的硬约束和停止条件见[架构 §7](./ARCHITECTURE.md)。

| 需要避免的推断 | 可复算的反例与验收依据 |
|---|---|
| 共同延迟、ITD 和深谷群延迟共用同一阈值 | 48 kHz 下 0.05 帧是 1.04 µs。若只有纯时差，两路等权相加在 16 kHz 的衰减约 0.012 dB。零点附近相位导数仍可能很大。[Liski 等（2021）](https://doi.org/10.1109/TASLP.2021.3087969) 的研究也说明群延迟的可闻性与信号和修正方向有关。对共同原点和实际双耳线索分别测量。 |
| 单个频点能代表整个频带 | 16 kHz 的 1 ERB 约 1,752 Hz。均匀功率谱中一个 5 Hz 频格完全消失，对整带功率的影响约 0.012 dB。稳定纯音仍需独立复测。G5 在 2–4 kHz 取 13 个等 ERB-rate 中心，通过自相关解析积分双耳合计功率，完整带翼约 1,880–4,228 Hz。逐耳和未平滑频谱同时留档。 |
| 过了听觉带宽检查就无可闻差别 | Toole 等《Sound Reproduction》第 4 版（2025），第 157、289、483 页，分别讨论 Q 与节目对侦测的影响、同一听觉带内的拍频和粗糙感、瞬态对振铃的激发。扬声器谐振实验的听阈不能直接套给耳机换路。项目在等功率频带外另留稳定单音，分开看短窗、持续时间与耳侧绝对电平。多带同向的宽缓变化即使各带合格，也应检查响度和音色。 |
| 主峰前有能量就违反因果性 | FIR 系数 [1, 1.2, 0.36] 的两个零点都在 −0.6，主峰在第二点。主峰前能量占总能量约 −4.10 dB。倒放后频谱幅值和主峰位置不变，零点却到了单位圆外。[T7](../../modules/binaural-renderer/tests/phase0_contracts.rs) 用独立相位与起点检查区分二者。[Kulkarni 与 Colburn](https://doi.org/10.1121/1.428571) 记录了佩戴位置对耳机传递函数的影响，校准另做留一验证。 |
| EDC 单调能证明没有拼接错误 | [Schroeder（1965）](https://doi.org/10.1121/1.1909343) 的原始逆积分每一步都减去非负能量。把 450 ms 衰减尾音在 45–55 ms 清零，逆积分仍然单调。应对齐时间窗检查缺失、重复与频带能量，并用有真实空洞的负例验证。 |
| 真人双耳晚尾应等于两支无遮挡话筒 | [Lindevald 与 Benade（1986）](https://doi.org/10.1121/1.394061) 比较了有头和无头时的声场相关性。应先平均相同频带的互谱和自谱，再以互谱实部除以两耳功率的几何均值。无头各向同性模型、包含头部衍射的合成场与实测 BRIR 分别使用相匹配的目标。 |
| 响度标定与输出真峰是同一测点 | [BS.1770-5](https://www.itu.int/rec/R-REC-BS.1770-5-202311-S/en) 保留为项目历史对照。[BS.1770-6](https://www.itu.int/rec/R-REC-BS.1770-6-202612-I/en) 的高采样率响度处理与附件 2 真峰重建须分别核对。44.1 kHz 的四倍为 176.4 kHz，低于 192 kHz。不能拿内部 48 kHz 的四倍测量替代重采样后的最终峰值。 |
| 耗时比例越低越好 | 假定独立 64 帧回调，48 kHz 的期限为 1.333 ms。均值 0.1 ms、P99.9 为 0.2 ms 的比值达到 2。均值 1.4 ms、P99.9 为 1.5 ms 的比值仅 1.07，但已错过期限。记录绝对时间与实际欠载，区别内部分区和外部回调。 |
| 窄峰或统计不显著就能证明定位好 | [Binaspect](https://arxiv.org/abs/2510.25714) 是无参考分析方法。稳定的错误方位也能形成尖峰。盲测按问题选择 [BS.1116](https://www.itu.int/rec/R-REC-BS.1116/en) 或 [BS.1534](https://www.itu.int/rec/R-REC-BS.1534/en)，报告有真值的方向误差、效应量和置信区间。要证明实用等效，应预先指定界限与统计功效。 |

## 8. 参考文献与来源目录

### 8.1 商业平台与专业监听规范
- Microsoft Learn — [Spatial Sound for app developers](https://learn.microsoft.com/en-us/windows/win32/coreaudio/spatial-sound)、[AudioObjectType](https://learn.microsoft.com/en-us/windows/win32/api/spatialaudioclient/ne-spatialaudioclient-audioobjecttype)、[ISpatialAudioClient](https://learn.microsoft.com/en-us/windows/win32/api/spatialaudioclient/nn-spatialaudioclient-ispatialaudioclient)、[ISpatialAudioClient2](https://learn.microsoft.com/en-us/windows/win32/api/spatialaudioclient/nn-spatialaudioclient-ispatialaudioclient2)、[ISpatialAudioObjectForHrtf](https://learn.microsoft.com/en-us/windows/win32/api/spatialaudiohrtf/nn-spatialaudiohrtf-ispatialaudioobjectforhrtf)、[ISpatialAudioObjectForMetadataCommands](https://learn.microsoft.com/en-us/windows/win32/api/spatialaudiometadata/nn-spatialaudiometadata-ispatialaudioobjectformetadatacommands)、[Audio Processing Object Architecture](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/audio-processing-object-architecture)；Xbox GDK — [Overview of spatial sound](https://docs.xbox.com/build/console-features/audio/overviews/spatial-audio-overview)。
- Apple Developer & Support — [PHASE](https://developer.apple.com/documentation/phase)、[Personalizing spatial audio in your app](https://developer.apple.com/documentation/phase/personalizing-spatial-audio-in-your-app)、[isListenerHeadTrackingEnabled](https://developer.apple.com/documentation/avfaudio/avaudioenvironmentnode/islistenerheadtrackingenabled)、[Personalized Spatial Audio (102596)](https://support.apple.com/en-us/102596)。
- Dolby / Sonarworks / Avid / ETSI — [Avid: Dolby Headphone Personalization (2026-04-28)](https://www.avid.com/resource-center/dolby-headphone-personalization)、[Sonarworks SoundID Tools](https://www.sonarworks.com/soundid-reference/tools/dolby-atmos-personalization)、[ETSI TS 103 190-2](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/)、[Dolby AC-4 Whitepaper](https://professional.dolby.com/siteassets/technologies/dolby_atmos_ac-4_whitepaper.pdf)。
- Sony / Fraunhofer — [Fraunhofer MPEG-H Audio](https://www.iis.fraunhofer.de/en/ff/amm/broadcast-streaming/mpegh.html)、[Sony 360VME Official (FAQ 2026.3.1)](https://www.sony.co.jp/Products/create360RA/360VME/)、[Sony 360SSM](https://www.sony.jp/home-theater/technology/contents.html)。
- 专业虚拟监听厂商 — [Smyth Research Downloads](https://smyth-research.com/downloads/)、[Genelec Aural ID](https://www.genelec.com/aural-id)、[Sennheiser Dear Reality Transition](https://www.sennheiser.com/en-us/immersive/dear-reality)、[Waves Abbey Road Studio 3](https://www.waves.com/plugins/abbey-road-studio-3)、[Steven Slate VSX](https://stevenslateaudio.com/en/vsx)、[Sonarworks SoundID VM PRO](https://www.sonarworks.com/soundid-vm-pro)、[dsoniq Realphones 2](https://www.dsoniq.com/realphones)、[APL VIRTUOSO v2](https://apl-hud.com/product/virtuoso/)、[APL pHRTF](https://apl-hud.com/product/phrtf/)、[FLUX SPAT Revolution Release Notes](https://doc.flux.audio/spat-revolution/Appendix_D_release_notes.html)、[Goodhertz CanOpener Studio](https://goodhertz.com/canopener-studio/)、[Acustica Sienna](https://sienna.acustica-audio.com/)。

### 8.2 开源引擎、开放标准、数据集、头追与 Rust 生态
- 开放标准与参考实现：[AOMedia IAMF v2.0.0 (2026-08-10)](https://aomediacodec.github.io/iamf/)、[IAMF v1.1.0](https://aomediacodec.github.io/iamf/v1.1.0.html)、[IAMF v1.0.0](https://aomediacodec.github.io/iamf/v1.0.0.html)、[OAR v1.0.0 Spec](https://aomedia.org/specifications/oar/)、[AOMediaCodec/oar](https://github.com/AOMediaCodec/oar)、[AOMediaCodec/roar](https://github.com/AOMediaCodec/roar)、[AOMediaCodec/libiamf](https://github.com/AOMediaCodec/libiamf)、[AOMediaCodec/iamf-tools](https://github.com/AOMediaCodec/iamf-tools)、[MPEG-I Part 4 (`ISO/IEC 23090-4:2025`)](https://www.mpeg.org/standards/MPEG-I/4/)、[SOFA Conventions (AES69-2022 / SOFA 2.1)](https://www.sofaconventions.org/mediawiki/index.php/Main_Page)。
- 开源 DSP SDK & 社区工具：[ValveSoftware/steam-audio v4.8.1](https://github.com/ValveSoftware/steam-audio/releases/tag/v4.8.1)、[resonance-audio/resonance-audio](https://github.com/resonance-audio/resonance-audio)、[Spatial_Audio_Framework v1.3.4](https://github.com/leomccormack/Spatial_Audio_Framework)、[SPARTA v1.8.2](https://github.com/leomccormack/SPARTA)、[IEM Plug-in Suite v1.16.0](https://git.iem.at/api/v4/projects/audioplugins%2FIEMPluginSuite/releases/v1.16.0)、[hoene/libmysofa](https://github.com/hoene/libmysofa)、[kcat/openal-soft](https://github.com/kcat/openal-soft)、[3DTune-In/3dti_AudioToolkit](https://github.com/3DTune-In/3dti_AudioToolkit)、[ebu/libear](https://github.com/ebu/libear)、[ebu/bear](https://github.com/ebu/bear)、[s3a-spatialaudio/VISR LICENSE](https://raw.githubusercontent.com/s3a-spatialaudio/VISR/develop/LICENSE.md)、[AudioGroupCologne/SUpDEq](https://raw.githubusercontent.com/AudioGroupCologne/SUpDEq/master/README.md)、[Any2HRTF/Mesh2HRTF](https://github.com/Any2HRTF/Mesh2HRTF/releases)、[Spatial-Audio-Metrics](https://raw.githubusercontent.com/Katarina-Poole/Spatial-Audio-Metrics/main/LICENSE)、[jaakkopasanen/Impulcifer](https://github.com/jaakkopasanen/Impulcifer)、[jaakkopasanen/AutoEq](https://github.com/jaakkopasanen/AutoEq)、[VoidXH/Cavern](https://github.com/VoidXH/Cavern)、[JamesDSPManager](https://github.com/james34602/JamesDSPManager)、[FFmpeg `bs2b`](https://ffmpeg.org/ffmpeg-filters.html)。
- 开放数据集：[SADIE II v2-2 (Apache-2.0)](https://www.york.ac.uk/sadie-project/database.html)、[SONICOM Ecosystem Catalog](https://ecosystem.sonicom.eu/databases)、[HUTUBS (CC BY 4.0)](https://doi.org/10.14279/depositonce-8487)、[FABIAN (CC BY-NC-SA 4.0)](https://doi.org/10.14279/depositonce-5718.2)、[SOFA Conventions Files](https://www.sofaconventions.org/mediawiki/index.php/Files)。
- 头追生态：[mpollow/CCTrack](https://raw.githubusercontent.com/mpollow/CCTrack/main/README.md)、[notam02/Teensy-Head-Tracker](https://raw.githubusercontent.com/notam02/Teensy-Head-Tracker/main/README.md)、[ThatMightyGuy/bno08x_hatire_headtracker](https://raw.githubusercontent.com/ThatMightyGuy/bno08x_hatire_headtracker/main/README.md)、[Supperware Head Tracker](https://supperware.co.uk/headtracker)、[OpenTrack 2026.1.0](https://github.com/opentrack/opentrack/releases/tag/opentrack-2026.1.0)、[FIocker/aap-head-tracker](https://raw.githubusercontent.com/FIocker/aap-head-tracker/main/README.md)、[StarNumber12046/airpods-head-track](https://raw.githubusercontent.com/StarNumber12046/airpods-head-track/main/README.md)、[MediaPipe Face Landmarker](https://developers.google.com/edge/mediapipe/solutions/vision/face_landmarker)。
- Rust crates（crates.io API）：[`sofar 0.4.2`](https://crates.io/api/v1/crates/sofar)、[`fft-convolver 0.4.0`](https://crates.io/api/v1/crates/fft-convolver)、[`realfft 3.5.1`](https://crates.io/api/v1/crates/realfft)、[`rustfft 6.4.1`](https://crates.io/api/v1/crates/rustfft)、[`rubato 5.1.1`](https://crates.io/api/v1/crates/rubato)、[`wide 1.8.0`](https://crates.io/api/v1/crates/wide)、[`pulp 0.22.3`](https://crates.io/api/v1/crates/pulp)、[`fearless_simd 1.4.0`](https://crates.io/api/v1/crates/fearless_simd)、[`cpal 0.18.2`](https://crates.io/api/v1/crates/cpal)、[`fundsp 0.23.0`](https://crates.io/api/v1/crates/fundsp)、[`firewheel 0.15.0`](https://crates.io/api/v1/crates/firewheel)、[`hrtf 0.10.0`](https://crates.io/api/v1/crates/hrtf)。

### 8.3 同行评审论文与最新预印本
- **SH / MagLS / BiMagLS / eMagLS / 参数化渲染**：
  - Schörkhuber, Zaunschirm & Höldrich (2018), *DAGA 2018*, pp. 339–342 ([PDF](https://pub.dega-akustik.de/DAGA_2018/data/articles/000301.pdf)); Zaunschirm, Schörkhuber & Höldrich (2018), *JASA* 143(6):3616–3627, DOI `10.1121/1.5040489`.
  - Ben-Hur, Brinkmann, Sheaffer, Weinzierl & Rafaely (2017), *JASA* 141(6):4087–4096, DOI `10.1121/1.4983652`.
  - Ben-Hur, Alon, Mehra & Rafaely (2019), *IEEE/ACM TASLP* 27(12):2249–2262, DOI `10.1109/TASLP.2019.2945479`; (2021), *IEEE/ACM TASLP* 29:901–913, DOI `10.1109/TASLP.2021.3055038`.
  - Engel, Goodman & Picinali (2022), *Acta Acustica* 6:4, DOI `10.1051/aacus/2021055` (`isaacengel/BinauralSH`).
  - Deppisch, Helmholz & Ahrens (2021), *I3DA 2021*, pp. 1–7, DOI `10.1109/I3DA48870.2021.9610864`; Helmholz, Deppisch & Ahrens (2023), *DAGA 2023*, pp. 1679–1682 ([PDF](https://research.chalmers.se/publication/535525/file/535525_Fulltext.pdf)).
  - Hold et al. (2019), *ICASSP 2019*, DOI `10.1109/ICASSP.2019.8683751`; Hold, Pulkki, Politis & McCormack (2024), *IEEE/ACM TASLP* 32:651–665, DOI `10.1109/TASLP.2023.3328284`.
  - Politis, Vilkamo & Pulkki (2015), *IEEE JSTSP* 9(5):852–866, DOI `10.1109/JSTSP.2015.2415762`; Politis, McCormack & Pulkki (2017), *WASPAA*, DOI `10.1109/WASPAA.2017.8170059`; Politis, Tervo & Pulkki (2018, COMPASS), *ICASSP*, DOI `10.1109/ICASSP.2018.8462608`.
  - McCormack et al. (2020, HO-SIRR), *JAES* 68(5):338–354, DOI `10.17743/jaes.2020.0026`; McCormack et al. (2022), *TASLP* 30:2062–2075, DOI `10.1109/TASLP.2022.3182857`; McCormack et al. (2022, 6DoF), *JAES* 70(5):355–372, DOI `10.17743/jaes.2022.0010`.
  - Lübeck et al. (2020), *JAES* 68(6):428–440, DOI `10.17743/jaes.2020.0038`; Zotter & Frank (2019), *Ambisonics*, DOI `10.1007/978-3-030-17207-7`; Herre et al. (2015), *JSTSP* 9(5):770–779, DOI `10.1109/JSTSP.2015.2411578`.
- **上采样、最小相位/ITD、近场 DVF 与 OBR/评测**：
  - Pörschmann, Arend & Brinkmann (2019, SUpDEq), *TASLP* 27(6):1060–1071, DOI `10.1109/TASLP.2019.2908057`; Pörschmann & Arend (2020), *JAES*, DOI `10.17743/jaes.2020.0033`; Arend, Brinkmann & Pörschmann (2021), *JAES*, DOI `10.17743/jaes.2020.0070`; Arend, Pörschmann, Weinzierl & Brinkmann (2023, MC-TA), *TASLP* 31:3783–3799, DOI `10.1109/TASLP.2023.3313908` / `arXiv:2303.09966`; Pörschmann, Lübeck & Arend (2024), *JAES* 72(10):726–738, DOI `10.17743/jaes.2022.0166`.
  - Kulkarni, Isabelle & Colburn (1999), *JASA* 105(5):2821–2840, DOI `10.1121/1.426898`; Kuhn (1977), *JASA* 62(1):157–167, DOI `10.1121/1.381498`; Aaronson & Hartmann (2014), *JASA* 135(2):817–823, DOI `10.1121/1.4861243`; Laakso et al. (1996), *IEEE SPM* 13(1):30–60, DOI `10.1109/79.482137`.
  - Brungart & Rabinowitz (1999), *JASA* 106(3):1465–1479, DOI `10.1121/1.427180`; Brungart, Durlach & Rabinowitz (1999), *JASA* 106(4):1956–1968, DOI `10.1121/1.427943`; Kan, Jin & van Schaik (2009), *JASA* 125(4):2233–2242, DOI `10.1121/1.3081395`; Spagnol, Tavazzi & Avanzini (2017), *Appl. Acoust.* 115:61–73, DOI `10.1016/j.apacoust.2016.08.015`.
  - Cuevas-Rodríguez et al. (2019, 3DTI), *PLOS ONE*, DOI `10.1371/journal.pone.0211899`; Wefers (2015), RWTH Aachen ([Record 466561](https://publications.rwth-aachen.de/record/466561)); Gayer et al. (2025), `arXiv:2507.11091`.
  - Sochaczewska et al. (2026, OBR), [`arXiv:2612.06005`](https://arxiv.org/abs/2612.06005); Biswas & Jiang (2025, RF-GML), [`arXiv:2409.10210`](https://arxiv.org/abs/2409.10210); Barry et al. (2025, Binaspect), [`arXiv:2510.25714`](https://arxiv.org/abs/2510.25714); McKenzie et al. (2022), *Appl. Sci.*, DOI `10.3390/app12052441`.
- **HRTF 个性化、BEM、神经算子与 HpTF**：
  - Pirard, Picinali & Poole (2026), [`arXiv:2603.24104`](https://arxiv.org/abs/2603.24104); Pirard & Poole (2026, AES AVAR), [`arXiv:2606.30114`](https://arxiv.org/abs/2606.30114); Poole & Picinali (2026), [`arXiv:2608.16722`](https://arxiv.org/abs/2608.16722); Poole et al. (2025, SONICOM Extended), [`arXiv:2507.05053`](https://arxiv.org/abs/2507.05053); Engel et al. (2023), *JAES*, DOI `10.17743/jaes.2022.0066`.
  - Li, Zhu & Bao (2026), [`arXiv:2612.12910`](https://arxiv.org/abs/2612.12910); Pirard et al. (2025), `arXiv:2510.02813`; Di Giusto et al. (2024), `arXiv:2408.16410`; Giusto et al. (2023), *Acta Acustica*, DOI `10.1051/aacus/2023049`; Johansson et al. (2022), *JAES*, DOI `10.17743/jaes.2022.0038`; Mäkivirta et al. (2020), OpenAlex `W3035685896`.
  - Krishnan, Zhang, Duraiswami & Brown (2026, SPARO), [`arXiv:2610.20400`](https://arxiv.org/abs/2610.20400); Chen et al. (2026, GeoAtt), `arXiv:2609.25995`; Hu et al. (2025, GraphNF-SCA), `arXiv:2511.10697`; Masuyama et al. (2025, RANF), `arXiv:2501.13017`; Masuyama et al. (2024, NIIRF), `arXiv:2402.17907`; Zhang et al. (2023, HRTF Field), `arXiv:2210.15196`; Hogg et al. (2025, LAP24 Task 2), *IEEE OJSP*, DOI `10.1109/ojsp.2025.3588776`; Daugintis et al. (2025, LAP24 Task 1), *IEEE OJSP*, DOI `10.1109/ojsp.2025.3592601`.
  - Zhang et al. (2025, Meta), `arXiv:2507.02815`; Barumerli et al. (2026), `arXiv:2606.24367`; Martin & Picinali (2025), `arXiv:2510.09161`; Yamamoto & Igarashi (2017), *ACM TOG*, DOI `10.1145/3130800.3130838`; Pelzer et al. (2020), *JASA*, DOI `10.1121/10.0002884`.
  - Deng & Yang (2015), *JASA*, DOI `10.1121/1.4926560`; Gómez Bolaños, Mäkivirta & Pulkki (2016), *JAES*, DOI `10.17743/jaes.2016.0030`; Denk, Kollmeier & Ewert (2018), *JAES*, DOI `10.17743/jaes.2018.0002`; Kohnen et al. (2021), *Acta Acustica* 5:58, DOI `10.1051/aacus/2021051`.
- **外化、RDE、动态房间与听觉负荷**：
  - Best et al. (2020), *Trends in Hearing* 24, DOI `10.1177/2331216520948390` ([PMC7488874](https://pmc.ncbi.nlm.nih.gov/articles/PMC7488874/)); Neidhardt, Schneiderwind & Klein (2022), *Trends in Hearing* 26, DOI `10.1177/23312165221092919` ([PMC9073123](https://pmc.ncbi.nlm.nih.gov/articles/PMC9073123/)).
  - Catic et al. (2013), *JASA*, DOI `10.1121/1.4812264`; (2015), *JASA*, DOI `10.1121/1.4928132`; Hassager et al. (2016), *JASA*, DOI `10.1121/1.4950847`; Li et al. (2019), *Appl. Sci.* 9(3):460, DOI `10.3390/app9030460`; Li et al. (2020), *Acta Acustica* 4(5):21, DOI `10.1051/aacus/2020020`; Baumgartner & Majdak (2021), *Acta Acustica* 5:59, DOI `10.1051/aacus/2021053`; Song Li (2021), DOI `10.15488/11157`.
  - Werner et al. (2016), *QoMEX*, DOI `10.1109/QoMEX.2016.7498973`; Klein, Werner & Mayenfels (2017), *JAES* 65(3):178–187, DOI `10.17743/jaes.2016.0072`; Werner et al. (2021), *Appl. Sci.* 11(3):1150, DOI `10.3390/app11031150`; Stitt, Picinali & Katz (2019), *Sci. Rep.* 9:1063, DOI `10.1038/s41598-018-37873-0`; Brinkmann, Lindau & Weinzierl (2017), *JASA*, DOI `10.1121/1.5005606`; Lindau & Weinzierl (2012), *AAA*, DOI `10.3813/AAA.918562`; Brimijoin et al. (2013), *PLOS ONE*, DOI `10.1371/journal.pone.0083068`; Hendrickx et al. (2017), *JASA*, DOI `10.1121/1.4978612`; Tomasetti & Turchet (2023), *IEEE THMS*, DOI `10.1109/thms.2023.3270703`.
  - Allen & Berkley (1979), *JASA*, DOI `10.1121/1.382599`; Kendall (1995), *CMJ*, DOI `10.2307/3680992`; De Sena et al. (2015, SDN), *TASLP*, DOI `10.1109/TASLP.2015.2438547` / `arXiv:1502.05751`; Dal Santo et al. (2025, 4-line FDN), *EURASIP J. ASMP*, DOI `10.1186/s13636-025-00401-w` / `arXiv:2402.11216`; Fagerström et al. (2024, DVN), `arXiv:2403.20090`; Götz et al. (2023, Common-Slope), *TASLP*, DOI `10.1109/TASLP.2023.3317572`; Götz et al. (2022), `arXiv:2205.09644`; Thakkar et al. (2025), *Front. Neurosci.*, DOI `10.3389/fnins.2025.1655826`; Zhu et al. (2025), `arXiv:2508.10924`; Koyama, De Sena et al. (2025), *ICASSP 2025*, DOI `10.1109/ICASSP49660.2025.10890366`.

### 8.4 本地 `acoustics-kb` 一手标准与仓库锚点
- `acoustics-kb`（原调研资料索引）：`ID=27`（`ISO/IEC 23008-3:2022` MPEG-H 3D Audio）；`ID=23`（Gumerov et al., UMD CS-TR-4936, 2009）；`ID=37`（Zotkin, Duraiswami & Gumerov, IEEE WASPAA 2009）；`ID=187`（Năstasă 2022 MSc Thesis）；`ID=14`（Olive, AES 157, 2024）；`ID=18`（Olive & Clark, AES 159, 2025）；`ID=15`（Temme, Olive et al., AES 137, 2014）；`ID=12`（Toole, *Sound Reproduction* 4th Ed., 2025）；`ID=5`（*DRC* Digital Room Correction 文档）。
- Merula 仓库基石：`README.md`、`AGENTS.md`、`docs/architecture.md`、`contracts/output-layouts.json`、`modules/croksor/src/render/backend.rs`、`modules/croksor/src/packet.rs`、`modules/croksor/src/input/capture_input.rs`、`modules/croksor/src/render/olr_input.rs`、`modules/croksor/src/output/output_pool.rs`、`modules/croksor/src/dsp/convolution.rs`、`modules/croksor/abi-exports.json`、`modules/zig-scheduler/playback.schema.json`、`modules/visualization-frontend/configuration.js`。
