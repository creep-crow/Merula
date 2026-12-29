# Design System: Merula

> **对象范围**：Merula（原 Native Spatial Pipe / NSp）全栈界面——覆盖 **Spatial Observatory（空间音频观察台：`index.html` WebGL2 声航 / 声谱与 12 声道电平阵）**、**Pipeline & DSP Configuration（输出链路、参数均衡 EQ、分区 FFT FIR 卷积、逐声道校准与测试音台：`configuration.html`）**，以及后续演进的 **WebView2 / FSA 桌面宿主壳体与内嵌分析器表面**。
>
> **设计谱系**：本规范综合四大来源并严格执行「**借工作，不借配件**」原则——① **Merula（*Turdus merula* 乌鸫）**的生物材料与声学母题；② **`chlora-ui`** 的桌面专业音频工程架构、四层色域隔离、数值事务与 WebView 护栏；③ 本地 **`kkmfd` PV × `motion-design-judgment`** 的限色预算、中性余量、2D 凌驾 3D 刀刻锐度与反平庸动效哲学；④ 开源与工业音频界标杆（**Braun / Dieter Rams、Teenage Engineering、Fors、Goodhertz、Monome Norns、Rerun.io、IEM Plugin Suite、SPAT Revolution、L-ISA、PlugData、Helvum、Audacity 4**）的功能主义实践。

---

## 0. 命名溯源、四源融合与权威裁决顺序

### 0.1 为什么叫 Merula（*Turdus merula* · 乌鸫）？

在鸟类学与欧洲声景美学中，**乌鸫（*Turdus merula*）**拥有两项极度克制且精准呼应空间音频工程的天然特征：

1. **视觉二元性（Obsidian Plumage × Carotenoid Orbital Ring）**：雄性乌鸫全身覆以吸光哑光黑曜羽色（非纯黑塑料反光，而是在微光下呈极低彩度暖炭黑的丝绒质感），唯独喙部与眼周细环（Orbital Eye-Ring）呈现高辨识的类胡萝卜素金琥珀色——自然界最极致的「90% 哑光无彩底 + 1 个诚实生理信号强调色」范式；雌鸟与拂晓屋檐石材则提供低对比暖灰石材日间色谱。
2. **生物声学定位（Spatial Dusk Chorus · 2–5 kHz Harmonic Clarity）**：乌鸫在黄昏与黎明于高处唱出清澈如长笛的空间短语，并能随城市低频噪声主动抬升基频以避开频谱掩蔽——这正是 Merula 作为「开放声场观测台 + 实时多声道空间管线宿主」的诗性内核：**在复杂多声道信号流中保持清晰分离、零掩蔽、可精确测量的空间秩序**。

> **具象禁令**：禁止在界面任何位置出现具象鸟类剪影、羽毛插画或动物吉祥物图标。Merula 的命名转译必须 100% 通过**哑光黑曜底板、单一眼环金琥珀（Orbital Amber）信号色、`1px` 眼环同心方位标尺（Orbital Reticle）与长笛般干净的零色偏声学画布**实现。

### 0.2 四大设计支柱：精确继承与明确剔除

| 设计源 | Merula 继承的「工作」与工程资产 | Merula 刻意剔除的「配件」与历史包袱 |
|---|---|---|
| **Chlora (`chlora-ui`)** | 四层隔离色域；连续硬件底板替代悬浮卡片笼；OKLCH 感知均衡语义色；直接拖调数值字段（`7% / 12% / 16%` 材质 + 6 条校验事务 + `aria-hidden` DOM 测宽 + 真负号 `U+2212`）；四轨 `:focus-visible`；Desktop WebView 护栏；信号 ballistics 与 UI 过渡分离；`preview07` 三层抽象功能图标；多线索 `S / M / Ø` 与刷选交互 | 剔除 Chlora 的暖奶油羊皮纸（`#FFF7E9`）、古典酒红（`#7A2E3A`）与花体手写标题字体 `Charm`（属于 Ocrel Foundry 制琴纸媒宇宙，不属 Merula 黑曜声学仪）；剔除 Chlora 审计台账中已知的多调色板入口锁死与选择性焦点漂移 |
| **本地 `kkmfd` PV × `motion-design-judgment`** | **借工作不借配件**；**颜色是一笔预算**（`88%+` 中性底 + 1 个主强调色，让颜色出现即代表事件）；**中性色留出余量**（底板离 `#000`/`#FFF` 保留亮度裕度以承托瞬态高光与削波峰值）；**2D 凌驾 3D 刀刻锐度**（WebGL 声场云雾负责空间纵深，上覆 `1px` 坐标环与等宽读数零模糊、零毛玻璃糊雾）；**不动的框承载高频内容**（锁死列宽与坐标骨架，吸收 30 fps 遥测零抖动）；**反软绵动效**（禁对称 `0.3s ease`，改快出定型与 0ms 命令提交）；**`≤ 3 Hz` 光敏硬红线** | 剔除字面化的 `y=540` 粉红长卷尺、Datamosh 故障、像素拉伸条、Windows 崩溃弹窗、1 帧全屏阈值频闪、非等比压扁拉伸字体以及 8 声部杂志拼贴（破坏专业声学工具可读性与双字体上限） |
| **开源 / 工业音频标杆** | **Braun / Dieter Rams & Teenage Engineering**：少即更好、哑光工业底板、单一校准信号橙琥珀严格绑定功能、瑞士网格对齐；**Fors / Goodhertz / Monome Norns**：数字原生反拟物、以排版与等宽数字本身作为操控界面、战略性留白；**Rerun.io**：工作区首屏直入 3D 空间遥测视口 + 紧凑检查器蓝图；**IEM Plugin Suite / SPAT Revolution / L-ISA / PlugData / Helvum / Audacity 4**：球面方位/俯仰数学透明、DSP/UI 无锁解耦、多声道 LFE 分离、完整键盘与高对比无障碍 | 剔除木纹侧板、拉丝金属高光反射、赛博科幻霓虹青光圈、营销落地页 Hero 横幅与通用未定制组件库默认值 |
| **Merula 现行原型代码审计** | 保留其真实的声学工程骨架：双模式 WebGL2 观察台（声航 / 声谱）、12 声道 RMS+Peak+Clip 电平阵、实时生效 vs 重启生效分区、参数 EQ 交互曲线、分区 FFT FIR 卷积、逐声道测试音与 `S/M/Ø`、双语 `i18n`、零外部 CDN 本地自包含交付与 `test-contrast.js` WCAG 2.2 AA/AAA 契约 | 彻底淘汰现行 `style.css` 与 `configuration.css` 中的 AI 暗青模板色（`#0b1015` / `#15252c` / `#4fd1a5`）、发光绿点 `box-shadow`、AI 眉标 `.eyebrow`（`SPATIAL OBSERVATORY / 01`）、`8px–10px` 不可读微字、两套页面割裂的 Token 系统、原生 `<input type="number">` 微调箭头与 `86px` 顶栏 + 冗余标题区对三维主舞台的纵向挤压 |

### 0.3 规范四层冲突裁决顺序（继承自 Chlora L0–L3）

当局部实现与文档冲突时，按以下从高到低的优先级裁决：
1. **安全与无障碍红线**：WCAG 2.2 AA/AAA 对比度（`test-contrast.js`）、`forced-colors: active`、光敏安全 `≤ 3 Hz`、音频线程绝不被 UI 阻塞。
2. **本规范核心契约（§1–§6、§8–§9）**：四层色域隔离、OKLCH 令牌、排版双字体约束、直接拖调与 6 条校验事务、四轨 `:focus-visible`、动效与信号 ballistics 分离及质量门禁。
3. **表面架构蓝图（§7）**：观察台与配置台的具体布局、组件升级与 WebGL2/HUD 分层规范。
4. **现行原型兼容层**：在渐进迁移期间保留未重构控件的语义合约，严禁将旧青绿色或旧 `8px` 字号反向扩散到新模块。

---

## 1. Visual Theme & Atmosphere（视觉主题、氛围与四维刻度）

### 1.1 四维美学刻度校准（4-Dial Aesthetic Calibration）

| 维度 | 档位 | Merula 校准定义 |
|---|---|---|
| **Creativity（表达度）** | **`6 / 10`** | 拒绝平庸 SaaS 仪表盘，通过「乌鸫黑曜底板 + 单一眼环琥珀信号 + 瑞士工程刻度 + 2D/3D 刀刻分层」建立极强辨识度；同时克制杂志化花哨排版，不干扰精密声学判读 |
| **Density（信息密度）** | **`8 / 10`** | 专业桌面声学仪（Cockpit-Dense）：首屏直接呈现三维观察台与 12 声道电平，配置台一屏直达实时 DSP；用 `1px` 细线、连续底板与凹槽区隔替代厚重卡片边框 |
| **Variance（版式变化度）** | **`4 / 10`** | 强结构秩序下的功能不对称（非均分三卡）：观察台采用「主声场舞台 `1fr` + 固定 `304px` 右检查器 + 底部满幅 12 声道电平轨」的稳定声学工作台骨架，变化全部留给实时声场信号 |
| **Motion Intent（动效意图）** | **`5 / 10`** | 机械校准仪器手感：命令提交 `0ms` 即时锁态、材质反馈 `180ms` 双向可打断、抽屉/面板 `220–260ms` 快出定型；实时电平与 WebGL 声场严格走真实测量 ballistics，零装饰性呼吸浮动画 |

### 1.2 氛围定义

Merula 应当像一台**置于暗室消声观测席上的瑞士—北欧精密声学仪（Nagra / Braun 硬件克制 × Teenage Engineering 标尺秩序 × Chlora 哑光板面 × Rerun 空间遥测视口）**。界面本身保持沉静、哑光、低反射率，把全部视觉张力让渡给**真实的声音向量、能量热区、EQ 频响曲线与削波事件**。在关闭动画的静帧下，每一屏依然具备印刷级版式秩序；在 30 fps 实时遥测涌入时，静态骨架纹丝不动，唯有数据本身在呼吸。

---

## 2. Color Palette & Roles（基于 OKLCH 力学与四层色域隔离）

### 2.1 推导简报（Derivation Brief）

- **Polarity（极性）**：**Dark-First（暗室黑曜优先）** + **Dawn Limestone（拂晓石灰石日间模式）** 完整双主题体系（通过 `:root[data-theme="dark"|"light"]` 切换，默认 `dark` 以匹配长时间空间监听与三维 WebGL 观测场景）。
- **Neutral Temperature（中性温区）**：**单一微暖矿物炭黑 / 暖灰石材轴（`OKLCH H ≈ 70°–95°`, `C ≤ 0.014`）**——全工作区绝不混入冷青蓝灰（彻底清除旧版 `#0b1015` / `#15252c` 冷青灰）；**分析器与三维声场舞台严格隔离为零彩度纯中性灰（`C = 0.000`）**，防止暖底偏置声谱与声场色彩判断。
- **Subject Materiality Sources（实体材质源）**：
  1. 雄性乌鸫哑光黑曜飞羽（Matte Obsidian Plumage）→ 暗色工作区三阶哑光底板；
  2. 乌鸫类胡萝卜素喙与眼周细环（Carotenoid Bill & Orbital Ring）→ 全站唯一品牌/焦点/主操作强调色 **Orbital Amber**；
  3. 拂晓石灰石屋脊与消声室微穿孔板（Dawn Limestone & Acoustic Perforated Plate）→ 日间底板与零彩度观测舞台。

### 2.2 四层场景色域隔离边界（继承自 Chlora）

Merula 严禁把同一套颜色不加区分地涂满所有区域，必须严格划分四个功能色域：

| 色域层级 | 承载表面 | 色域纪律与边界 |
|---|---|---|
| **Surface 1 · 主工作区底板** | 顶栏、侧检查器、配置表单、预设条、校准矩阵、底部提交坞 | 暗色采用 **Obsidian Plumage** 哑光三阶底板（`#0E0D0C → #161513 → #1F1E1B`）；浅色采用 **Dawn Limestone**（`#F3F1EC → #FAF9F5 → #E8E5DD`）。用连续底板与 `1px` 细线分区，禁嵌套悬浮卡片笼 |
| **Surface 2 · 零彩度声学舞台与分析器** | WebGL2 三维声航/声谱视口、Parametric EQ SVG 曲线图、声道电平轨道、实时频谱画布 | 强制 **`OKLCH C = 0.000` 绝对零色偏中性灰**（暗 `#0E0E0E` / `#171717`，浅 `#EAEAEA`）。禁止将品牌琥珀色当作普通背景光晕铺满分析器，避免扭曲声能读数 |
| **Surface 3 · 深度暗房与离线回放检视** | Wwise 录制回放、长时窗历史对比、全屏声场检视（`:fullscreen`） | 锁定暗色深度舞台（`#0E0E0E`），退化或陈旧读数通过降亮至 `--ink-muted` 保留槽位，不坍塌布局 |
| **Surface 4 · 桌面托盘 / 内嵌 WebView2 瞬切壳体** | FSA 托盘状态弹层、独立快速路由/测试音小窗 | 主题切换与状态呈现采用 **`0ms` 瞬切**（不跑 `320ms` 全窗材质过渡），与 Chlora VST3/工具瞬切原则一致 |

### 2.3 Dark Theme：`Obsidian Plumage`（默认暗色主题 · 经数学实测验证）

> 以下所有色值均经 WCAG 2.2 相对亮度公式与 OKLCH 转换脚本逐对实测：主墨对比度 `≥ 13.4:1`，次墨/弱化墨在所有底板上 `≥ 5.05:1`（AA `4.5:1`），交互边框 `≥ 3.34:1`（SC 1.4.11 `3.0:1`），`prefers-contrast: more` 全线 `≥ 7.74:1`（AAA `7.0:1`）。

| Token | 描述名 | Exact Hex | Verified `oklch()` | 实测最低对比度 | 功能角色 |
|---|---|---|---|---|---|
| `--bg-canvas` | **Obsidian Plumage** | `#0E0D0C` | `oklch(0.160 0.003 67.6)` | — | 主窗口底层画布（`L=0.16` 留出纯黑余量） |
| `--bg-surface` | **Satin Feather Plate** | `#161513` | `oklch(0.196 0.004 84.6)` | — | 主面板、检查器、配置区连续底板（`+0.036 L`） |
| `--bg-raised` | **Barbed Charcoal Bar** | `#1F1E1B` | `oklch(0.235 0.006 91.6)` | — | 顶栏控件、悬停行、底部提交坞、弹层（`+0.039 L`） |
| `--bg-well` | **Recessed Quill Well** | `#0B0A09` | `oklch(0.146 0.003 68.6)` | — | 凹陷输入框、电平槽、代码/JSON 只读区 |
| `--stage-ground` | **Anechoic Neutral Black** | `#0E0E0E` | `oklch(0.164 0.000 89.9)` | — | Surface 2 零彩度三维舞台与 EQ 绘图底（`C=0`） |
| `--stage-surface` | **Anechoic Neutral Plate** | `#171717` | `oklch(0.205 0.000 89.9)` | — | Surface 2 零彩度分析器抬升层（`C=0`） |
| `--surface-scrim` | **Stage HUD Scrim** | `rgba(14, 14, 14, 0.86)` | — | 叠底后 `5.81:1` | 三维视口 2D HUD 读数衬条（禁高模糊毛玻璃糊字） |
| `--ink-primary` | **Dawn Bone Ink** | `#EAE6DF` | `oklch(0.926 0.010 81.8)` | `13.40:1` (on raised) | 主正文、标题、激活数值读数（非刺眼纯白） |
| `--ink-secondary` | **Weathered Ash** | `#ACA79E` | `oklch(0.730 0.014 82.4)` | `6.98:1` (on raised) | 次级说明、表单标签、表头、非激活选项 |
| `--ink-muted` | **Muted Feather Ash** | `#928D84` | `oklch(0.645 0.014 82.4)` | `5.05:1` (on raised) | 辅助说明、单位、坐标刻度与遥测元数据（映射到 `--text-muted`） |
| `--border-hairline` | **Quill Hairline** | `#2B2926` | `oklch(0.282 0.006 78.2)` | — | `1px` 非交互区域分隔线、表行横线 |
| `--border-control` | **Machined Rim** | `#736F68` | `oklch(0.543 0.012 81.8)` | `3.34:1` (on raised) | 交互控件、输入槽、声道卡与开关的默认 `1px` 边界 |
| `--border-control-active` | **Engaged Rim** | `#918B81` | `oklch(0.639 0.016 80.7)` | `4.93:1` (on raised) | 悬停或激活控件强化边界 |
| `--accent` | **Orbital Amber** | `#E39E38` | `oklch(0.750 0.139 72.6)` | `7.33:1` (on raised) | **全站唯一主强调色**：主 CTA、`:focus-visible`、眼环准星、激活态下划线（`C=0.139 ≤ 0.20`） |
| `--accent-hover` | **Sunlit Saffron** | `#EEB050` | `oklch(0.798 0.133 75.5)` | `8.70:1` (on raised) | 主按钮悬停态 |
| `--accent-ink` | **Obsidian On Amber** | `#13110D` | `oklch(0.179 0.009 84.6)` | `8.27:1` (on accent) | 主实心按钮上的深墨文字 |
| `--accent-surface` | **Amber Well Tint** | `#2B2112` | `oklch(0.255 0.030 76.9)` | — | 选中分段、选中声道/EQ 作用域的低噪底色 |
| `--text-on-active` | **Luminous Saffron Ink** | `#F2BE68` | `oklch(0.831 0.120 78.5)` | `9.29:1` (on tint) | 激活分段按钮与选中作用域的文字色 |

### 2.4 Light Theme：`Dawn Limestone`（日间声学室伴随主题 · 经实测验证）

不把暗色色值机械反相，而是按感知亮度重新定标（`L ∈ [0.958, 0.982]`，`C ≤ 0.013`）：

| Token | 描述名 | Exact Hex | Verified `oklch()` | 实测最低对比度 | 功能角色 |
|---|---|---|---|---|---|
| `--bg-canvas` | **Dawn Limestone** | `#F3F1EC` | `oklch(0.958 0.007 88.6)` | — | 日间主画布（暖石材纸基，区别于 Chlora 奶油黄） |
| `--bg-surface` | **Chalk Drafting Plate** | `#FAF9F5` | `oklch(0.982 0.005 95.1)` | — | 日间主面板连续底板（`+0.024 L`） |
| `--bg-raised` | **Warm Pumice Band** | `#E8E5DD` | `oklch(0.922 0.011 89.7)` | — | 分组工具条、表头、底部提交坞 |
| `--bg-well` | **Recessed Stone Well** | `#DFDCD3` | `oklch(0.894 0.013 91.5)` | — | 输入框凹槽与电平底轨 |
| `--stage-ground` | **Neutral Drafting Gray** | `#EAEAEA` | `oklch(0.937 0.000 89.9)` | — | 零彩度日间 EQ / 分析器绘图底（三维声场仍默认暗室，允许显式切换） |
| `--ink-primary` | **Obsidian Quill Ink** | `#1D1C19` | `oklch(0.226 0.006 91.6)` | `13.54:1` (on raised) | 日间主墨 |
| `--ink-secondary` | **Slate-Umber Ink** | `#54514B` | `oklch(0.436 0.010 84.6)` | `6.28:1` (on raised) | 日间次墨 |
| `--ink-muted` | **Weathered Limestone Ink** | `#615D56` | `oklch(0.480 0.012 81.8)` | `5.20:1` (on raised) | 日间元数据与刻度文字 |
| `--border-control` | **Graphite Rule** | `#77736B` | `oklch(0.557 0.013 84.6)` | `3.75:1` (on raised) | 日间交互控件边框 |
| `--accent` | **Deep Saffron Ochre** | `#9E5A08` | `oklch(0.535 0.121 61.5)` | `4.75:1` (on canvas) | 日间眼环琥珀（压低明度确保白纸可读性） |
| `--accent-ink` | **Chalk On Ochre** | `#FAF9F5` | `oklch(0.982 0.005 95.1)` | `5.09:1` (on accent) | 日间实心主按钮文字 |
| `--accent-surface` | **Pale Saffron Wash** | `#F3E5CE` | `oklch(0.927 0.034 80.3)` | — | 日间选中态底色 |
| `--text-on-active` | **Burnt Ochre Ink** | `#6E3D03` | `oklch(0.412 0.093 61.7)` | `7.25:1` (on wash) | 日间选中态文字 |

### 2.5 信号色、状态色与音频后端身份色（严格与品牌强调色分离）

遵循 Chlora「**设置 ≠ 信号 ≠ 故障**」的硬隔离原则，绝不用品牌 Orbital Amber 画普通电平条或削波警报：

1. **声道电平与三维声场能量色标（`−60 dBFS → 0 dBFS`，承袭 Chlora 单色/灰褐电平克制与 `kkmfd` 限色铁律）**：
   - **低能基底（`−60` 至 `−24 dBFS`）**：`--meter-low: #5E5B55`（Deep Feather Ash，`oklch(0.472 0.010 84.6)`）——与底轨同温区微暖灰，冷静退后绝不引入杂散青蓝。
   - **常态声能（`−24` 至 `−12 dBFS`）**：`--meter-mid: #8C877E`（Warm Pewter，`oklch(0.625 0.015 82.4)`）——平滑承接人耳主要监听动态，低视觉疲劳。
   - **高能临近峰值（`−12` 至 `−3 dBFS`）**：`--meter-high: #D5CEC0`（Warm Ivory Crest，`oklch(0.853 0.021 85)`）——以纯度收敛、明度跃升表达高声压，确保削波红与 LFE 铜黄一瞬间跳出。
   - **Peak Hold 峰值丝线**：`--meter-peak: #F0ECE4`（`2px` 锐利水平标线，零 `box-shadow` 糊光晕）。
   - **LFE 独立低频色标**：`--meter-lfe: #C99F57`（Isolated Brass Ochre）——物理隔离于全带声道，不与主声道混淆。
   - **True-Peak Clip 削波警报（`≥ 0.0 dBFS`）**：`--clip-border: #E5534B`（Cinnabar Vermilion，`4.51–4.94:1`）、`--clip-text: #FF928B`（`7.75–8.48:1`）、`--clip-surface: #231212`、`--clip-badge-bg: #311616`（Light 模式对应 `#A8241F` / `#C4342F` / `#FAEAEA`）。
2. **Solo / Mute / Polarity (`S / M / Ø`) 多线索状态块（固定槽位 + 字母 + 色彩）**：
   - **Solo (`S`)**：Dark `#E8C366` + Ink `#18150D`（`10.79:1`）｜ Light `#E8BC52` + Ink `#1F1807`（`9.85:1`）。
   - **Mute (`M`)**：Dark `#D65A54` + Ink `#170C0B`（`4.98:1`）｜ Light `#B83B35` + Ink `#FAF9F5`（`5.37:1`）。
   - **Polarity (`Ø`)**：Dark `#6FA3C7` + Ink `#13110D`（`6.95:1`）｜ Light `#2C6287` + Ink `#FAF9F5`（`6.22:1`）。
3. **连接与运行时状态（禁霓虹发光点 `box-shadow`）**：
   - **Live Connected / Real-Time Apply**：Dark `#5CC49A`（Calm Emerald，`8.55:1`）｜ Light `#1E6F50`（`5.79:1`）——用实心 `6×6px` 锐圆点或左侧 `2px` 竖条表示，**严禁 `box-shadow: 0 0 8px` 发光光晕**。
   - **Stale / Restart Required / Offline Fallback**：Dark `#E6B55A` ｜ Light `#9E5A08`。
4. **音频后端 / 协议家族低彩度身份色（仿 Chlora `Approved B` 感知等亮原则，严禁 275°–330° 紫色）**：
   - **ASIO（硬件独占）**：Steel-Cerulean — Dark `#6FA3C7` (`6.73:1`) ｜ Light `#2C5E80` (`6.60:1`)
   - **Inferno AoIP（网络音频）**：Pine-Mineral — Dark `#7BC0A3` (`8.61:1`) ｜ Light `#26664D` (`6.45:1`)
   - **WASAPI（系统音频）**：Brass-Ochre — Dark `#C9A25B` (`7.65:1`) ｜ Light `#875C16` (`5.58:1`)
   - **LSAC（测量滤波双耳/立体声）**：Kiln Umber-Rose — Dark `#C98B7C` (`6.49:1`, `oklch(0.695 0.080 34.1)`) ｜ Light `#8A4C3E` (`6.26:1`, `oklch(0.487 0.087 33.7)`)
5. **无障碍双兜底（直接兼容 `modules/visualization-frontend/test-contrast.js`）**：
   - `@media (prefers-contrast: more)`：强制提升 `--text-muted` → `#E8E4DC`（`13.18:1`）、`--text-on-active` → `#FFE0A3`（`12.37:1`）、`--border-control` → `#B5B0A6`（`7.74:1`）、`--border-control-active` → `#F2BE68`（`9.29:1`）、`--clip-text` → `#FFD4D1`（`12.40:1`）、`--clip-border` → `#FFB0AB`（`9.59:1`），全项跨越 WCAG 2.2 AAA `7.0:1`。
   - `@media (forced-colors: active)`：所有交互边框映射至 `ButtonBorder`，选中/削波映射至 `Highlight`，`.meter-peak` 与 `.meter-zero-line` 锁定 `forced-color-adjust: none; background: Highlight`。

---

## 3. Typography Rules（排版架构、双语反演与零模糊尺度纪律）

### 3.1 严格双字体预算与零外部 CDN 离线交付

Merula 的前端由本地 Zig Web API Host（`127.0.0.1:8767`）直接提供，**不依赖任何外部 CDN**。借鉴 Chlora 的本地 `fonts/` OFL 打包模式与 Goodhertz / Fors 的数字原生排版哲学，全站锁死 **最多 2 套字体族**：

| 字体角色 | CSS Token | 离线 OFL 主字体 + 系统 / CJK 回退栈 | 职能分工 |
|---|---|---|---|
| **UI 与结构无衬线** | `--font-ui` | `'Space Grotesk', 'Noto Sans SC', 'Source Han Sans SC', 'PingFang SC', 'Microsoft YaHei UI', sans-serif` | 品牌字标、面板标题、导航、表单标签、说明正文与双语界面（**严禁 `Inter`、`Segoe UI` 主导或任何衬线体进入软件面板**） |
| **声学数据等宽体** | `--font-mono` | `'JetBrains Mono', 'Cascadia Mono', Consolas, 'Noto Sans Mono CJK SC', monospace` | **仅用于 Density > 7 声学仪器数据**：dBFS / Hz / ms / Q 数值框、方位角坐标、声道序号、WebSocket 地址、采样率/帧长状态与原始 JSON |

> **零 CLS 字体加载规范**：离线 `.woff2` 子集随 `modules/visualization-frontend/assets/fonts/` 分发，声明 `font-display: swap` 并为回退字体配置 `size-adjust` / `ascent-override`；全局锁死 **`font-synthesis: none`**（杜绝中文字体伪粗体/伪斜体糊边，同步继承 Merula 现行 `style.css` 与 Chlora Meris 的 CJK 防假斜体纪律）。

### 3.2 四阶专业工作台字号系统（首屏零 `< 13px` 铁律）

彻底废除现行 `style.css` 中难以辨认的 `8px / 9px / 10px` 微字。允许专业高密度仪表盘启用的第 4 阶微字仅用于首屏下方多列数据表与 SVG 刻度，**首屏任何可读文本严格 `≥ 13px`**：

| Token | 尺寸 | 字重 / 行高 | 追踪 (`letter-spacing`) | 适用范围 |
|---|---|---|---|---|
| `--text-brand` *(豁免)* | `1.125rem` (`18px`) | `700` / `1.0` | Latin `-0.03em` / CJK `0` | 顶栏 `Merula` 字标（视觉权重显著高于导航项） |
| `--text-heading` | `1.125rem` (`18px`) | `600` / `1.25` (CJK `1.4`) | Latin `-0.02em` / CJK `0` | 主视图与配置分区标题（`<h2>`），采用句首大写 Sentence Case |
| `--text-body` | `0.9375rem` (`15px`) | `400` / `1.55` (CJK `1.70`) | `0` | 说明文案、离线空态提示、配置指引、检视器描述（`max-width: 65ch` / CJK `38em`，全段统一字号，**禁 `.lead` 拆分**） |
| `--text-sm` *(首屏下限)* | `0.8125rem` (`13px`) | `500` / `1.35` | `0` | 顶栏导航、按钮、下拉、连接状态条、数值拖调框、检视器键值对、表头（所有首屏控件不得低于此级） |
| `--text-micro` *(第 4 紧凑阶)* | `0.75rem` (`12px`) | `500` / `1.25` | `0` (仅拉丁坐标码允许 `+0.03em`) | 仅限多列高密度表（12 声道电平角色标、EQ 曲线频率轴刻度、FIR 通道索引 `[L]`、`[LFE]`、时间码） |

### 3.3 CJK 双语反演与 `kkmfd` 信息分档转译

- **CJK 铁律**：中文环境下 `letter-spacing` 严禁小于 `0`；正文启用 `line-break: strict; word-break: auto-phrase`；数字与拉丁单位前保留一个不可断行空格（`48 kHz`、`−18.0 dBFS`、`4.5 ms`）。
- **真负号与静音符号**：一切声学数值强制使用真实排印负号 **`U+2212` (`−`)** 与无穷大 **`−∞`**（`≤ −99.5 dBFS`），禁用 ASCII 连字符 `-`。
- **借 `kkmfd` 的「要被读的 vs 结构索引」分工**：
  - *要被读的数据*（电平、频点、设备名、报错原因）：端正等宽 `tabular-nums`，固定预留最大宽度列（如 `−100.0 dBFS` 预留 `11ch`），实时跳动时相邻控件 **0px 抖动**。
  - *结构索引*（声道布局 `[7.1.4]`、采样制式 `48 kHz / 480f`、声道角标 `CH 01`）：克制置于骨架交汇处，字号不小于 `12px`，**严禁拉大字距的全大写装饰性 `.eyebrow` 眉标**（删除旧版 `SPATIAL OBSERVATORY / 01`、`SIGNAL INSPECTOR`、`RENDER-READY / FULL BAND`）。

---

## 4. Component Stylings, Numeric Interaction & 9-State Discipline

### 4.1 去除视觉噪音：零装饰胶囊、零卡片套卡片、零按钮墙

1. **连续底板取代卡片笼**：观察台（舞台 + 检查器）与配置台（状态摘要 + 表单分区）采用单一连续底板 `--bg-surface` 配合 `1px solid var(--border-hairline)` 结构细线切分，**严禁在卡片内部再嵌套带边框和圆角的二级卡片**。
2. **非按钮选择控件取代按钮墙**：
   - 模式切换（`声航 | 声谱`）、视角切换（`斜侧 | 正前 | 正上 | 左侧`）、时窗切换（`实时 | 10 分钟 | 1 小时`）、单位切换（`dB | 线性`、`ms | m | cm`）、EQ 纵轴量程（`±12 | ±24 dB`）与测试音波形选择，全部统一为**连体分段控件（Connected Segmented Control）**或**下划线 Tab 栏**，带滑动指示槽，而非一堆分散的独立边框按钮。
   - **主 CTA 稀缺原则**：每个独立操作区最多 **1 枚** 实心 Orbital Amber 主按钮（动词+宾语，如 `保存并实时应用`、`切换到演示`、`应用预设`），其余全部为扁平描边或幽灵命令按钮。
3. **零装饰性 Badge / Chip**：删除标题旁装饰标签（如旧版 `<h1>感受声场的流动<span>声航</span></h1>`）。圆角微标签仅保留给具有真实动态语义或可交互状态的单元（如 `CLIP` 削波锁存、EQ 通道活跃频段计数、实时连接状态）。

### 4.2 强制 9 态交互矩阵（9-State Component Contract）

| 状态 | Merula 工程视觉规范 |
|---|---|
| **1. `rest`** | 扁平 `--bg-surface` / `--bg-raised` 底板，`1px solid var(--border-control)`，圆角统一 `--radius-ctl: 4px`（容器 `--radius-panel: 6px`，零 `20px` / `9999px` 滥用），桌面控件高 `28px` / 紧凑 `24px`，触控设备自动扩展至 `≥ 44×44px` 命中区 |
| **2. `:hover`** | 严格包裹在 `@media (hover: hover) and (pointer: fine)` 内；底板平滑抬升至 `--bg-raised` 或本地 ink `7%` 浅染（`180ms ease`），边框升至 `--border-control-active`，**零外发光** |
| **3. `:active`** | 继承 Chlora `data-ui-action="momentary"`：**`0ms` 即时提交状态** + `inset 0 2px 3px rgba(0,0,0,0.28)` 稳定内凹压感，**禁止 `scale(0.95)` 或 `translateY` 位移抖动** |
| **4. `:focus-visible`** | 严格执行 **四轨 `:focus-visible` 分治体系**（见 §4.5），键盘可见、鼠标点击不闪框 |
| **5. `disabled`** | 原生 `disabled` 属性 + `opacity: 0.42` + 屏蔽 hover/scrub/编辑，旁边以明确文案说明禁用原因（如“增益已锁定（高通滤波器）”） |
| **6. `loading` / `pending`** | 按钮锁定原宽度防止整行回流（文字 `visibility: hidden` + 居中线性进度脉动），异步回包前阻断重复提交；数据面板使用同尺寸骨架微光条，**禁用圆形转圈 Spinner** |
| **7. `error` (`aria-invalid`)** | 仅在 `blur` / 提交后提示（绝不对未触碰的空栏实时报错）；边框转 `--clip-border`，栏下 `6px` 渲染带 `aria-describedby` 的行内修复指引，**禁用浏览器原生 validation 气泡与 `window.alert/confirm`** |
| **8. `empty` / `offline`** | 组合式空态（如离线遥测浮卡）：居中简明架构说明 + 单一主动作按钮（`切换到演示`）+ 次级动作（`立即重试`），**绝不只显示孤立的“暂无数据”** |
| **9. `success` / `applied`** | 行内持久反馈条（如配置坞 `#result` 与 `撤销` 按钮），附带明确的修订版本号与生效范围（`已实时应用 · 无中断` vs `已保存 · 重启会话后生效`） |

### 4.3 直接拖调数值字段与 6 条严格校验事务（完整继承 Chlora L2）

Merula 的配置台包含大量连续声学参数（EQ 频点 `Hz`、增益 `dB`、品质因数 `Q`、前级增益 `Preamp`、逐声道延时 `ms/m`、校准增益 `dB`、FIR 卷积增益、测试音电平 `dBFS`）。**必须全面淘汰浏览器原生 `<input type="number">` 旋转箭头**，升级为 Chlora 级直接拖调数值控件（**严格限定**：只读遥测值与非连续文本输入绝不附加拖调样式）：

1. **五态材质契约**：
   - *Idle*：透明底（或表格单元格内无额外框）、`5px` 圆角、`tabular-nums` + 明确单位；
   - *Hover*：本地 ink `7%` 填色 + `0 2px 7px color-mix(in srgb, var(--ink-primary) 16%, transparent)` 轻浮阴影（`180ms ease` 声明于 base 选择器实现可打断反转）；
   - *`:focus-visible` / 行内键入*：本地 ink `12%` 填色 + `3px` 圆角；
   - *Hover + `:focus-visible`*：**强制保持 `12%` 焦点底色 + hover 阴影**，hover 绝不可将 `12%` 覆回 `7%`；
   - *Disabled*：清除一切 hover/focus 材料并阻断拖拽。
2. **手势物理**：
   - **`3px` 死区阈值**：防止单击进入编辑时误触发数值跳变；
   - **`Shift` 精细档**：按住 `Shift` 切换 `5×–10×` 精调倍率（如增益 `0.25 → 0.05 dB/px`、延时 `0.1 → 0.01 ms/px`）；
   - **双击复位 + `Escape` 回滚**：双击复位至声学零点（`0.0 dB` / `0.0 ms`）；任何连续拖拽中途按 `Escape` 立即取消并回滚至拖拽前完整快照；
   - **键盘对等**：`ArrowUp/Down` 常规/精细步进，`PageUp/PageDown` 大步进，ARIA `valuemin`/`valuemax` 与指针范围严格一致。
3. **零抖动测宽**：预留最大合法值列宽（如 `−100.0 dB`），行内编辑态通过局部 `aria-hidden` DOM sizer（复制 `font`、`tabular-nums`、`letter-spacing` + `2px` caret 余量）测宽，禁用 Canvas `measureText` 或 `length * 1ch`。
4. **6 条严格提交校验事务（严禁 `parseFloat` 与静默夹值）**：
   1. 进入编辑瞬间捕获**未量化的底层浮点原值**与 `{ sessionId, revision, targetId }` 快照；
   2. 仅接受完整合法数值 token（允许参数声明的合法别名如 `−∞`），**严禁 `parseFloat('12abc')`、`Number('')` 或 `val || 0`**；
   3. 拖拽在边界夹值，**但自由键入越界或非法字符串在 `Enter`/`blur` 时必须拒绝并无声恢复编辑前原值**，严禁静默夹值至边界或写入无效 Undo 记录；
   4. 若键入中途触发了实时预览而最终提交非法或按 `Escape`，必须彻底回滚并清除脏预览；
   5. 点入后未改动文本直接 `Enter`/`blur`，严禁将高精度底层值重新量化为显示小数位；
   6. 若异步 `ACK` 返回时会话 `revision` 已变更或通道布局已切换，直接丢弃陈旧回包。

### 4.4 多通道刷选（Brush-Select）与三层功能图标（`preview07` 语法）

- **`S / M` 列刷选交互**：在 12 声道校准矩阵中，按住并沿纵列拖过多个通道的 `S`（Solo）或 `M`（Mute）键时，以**首个按下键的目标态**锁定本次刷选方向，高速划过自动补齐跳过的中间行，重入已访问行不反复翻转，`pointercancel`/`blur`/`Escape` 干净结束；相位反转 `Ø` 保持单击触发以防误扫全通道反相。
- **操作图标与功能图解**：
  - 全部操作图标（复位、暂停、全屏、关闭、展开、测试音停止）统一使用 **`16×16` / `20×20` 矢量 SVG**（`stroke-width: 1.75`, `stroke-linecap: round`, `currentColor`），**严禁使用 Unicode 字符**（清除旧版 `index.html` 中的 `↺`、`Ⅱ`、`⛶`、`↗`、`▸` 文本符号）。
  - 模块拓扑与路由示意图标遵循 Chlora `preview07` 三层语法：① `1.8px` `currentColor` 主骨架；② `0.42` 透明度次级参考线 + `0.12` 浅填；③ 单一信号路径以 `3.1px` 强调色描边并垫 `6.1px` 同底色避让描边，在黑曜与石灰石双底上均保持刀刻锐度。

### 4.5 Desktop WebView 护栏与四轨 `:focus-visible` 分治

考虑到 Merula 同时运行在现代浏览器与未来 WebView2 桌面壳体中，必须剥离网页文档感同时保持完整键盘可达性：

- **四轨 `:focus-visible` 分治**：
  1. *轨道 1 · 壳体命令、导航、列表与 `S/M/Ø`*：`2px` `--accent` 内缘框（`inset 0 0 0 2px var(--accent)`）或局部 `12%` 材质填色（禁浏览器默认焦点下划线）；
  2. *轨道 2 · 直接拖调数值字段*：本地 ink `12%` 填色 + `3px` 圆角（无外框，hover 不覆写）；
  3. *轨道 3 · 受限分析器与三维视口（WebGL `<canvas>` / EQ `<svg>`）*：锐利 `1.5px` `--accent` 框线 + `3px` 内缩间隙与底色隔断；
  4. *轨道 4 · 自定义画布手柄（EQ 频段节点、回放进度滑轨）*：节点外环加粗 `2px` 眼环琥珀光圈与实时坐标标签。
- **桌面外壳纪律**：非编辑区 `user-select: none; -webkit-user-drag: none`（输入域、原始 JSON 与说明文案显式放行）；关闭浮层/模态瞬间挂载 `inert` 并归还焦点至触发器；带 `position: fixed` 子菜单的上下文菜单**仅动画 `opacity`（`140ms`）**，严禁对菜单父容器加 `transform`；在输入框获焦期间全局抑制三维画布单键快捷键（`Space`、`R`、`0`、`+`/`−`）。

---

## 5. Layout & Responsive Principles（空间骨架与响应式纪律）

### 5.1 Workspace-First 首屏直入原则（消灭营销横幅与垂直浪费）

现行 `index.html` 在三维舞台上方堆叠了 `86px` 顶栏 + 大字 `<h1>` 工具条 + `live-bar` + `heading-panel`，在 `1080p` 屏幕上消耗超过 `260px` 高度，严重挤压三维观察台。Merula 必须全面转向 **Rerun / Chlora 式桌面工作台首屏结构**：

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ .merula-topbar (44px 固定高 · 1px 底细线 · 零阴影)                             │
│ [◉ Merula]  [ 声航 Navigation | 声谱 Spectrum ] [ 配置 Configuration ]        │
│                              [● 实时 48k/480f · ws://...8766] [数据源] [☀/☾] │
├────────────────────────────────────────────────────────┬─────────────────────┤
│ .observatory-stage (Surface 2 零彩度 #0E0E0E, 1fr)      │ .signal-inspector   │
│  ┌─ 2D Crisp HUD (top-left, 0 blur): 质量 · 相对方位    │ (固定 304px 宽)      │
│  │  (top-right): [斜侧|正前|正上|左侧] [复位][暂停][全屏] │  • 活动对象 / 覆盖率 │
│  │                                                     │  • 声航运动参考摘要  │
│  │        3D WebGL2 Sound Field + Orbital Reticle      │  • 选中对象详情      │
│  │        (1px 方位刻度环 · 7.1.4 扬声器节点 · 垂落投影)  │  • PCM 上混声床折叠  │
│  │                                                     │  • 统一音频链路诊断  │
│  └─ (bottom): 交互提示 · 减少动态 · 取消选择 | −60..0 标尺│  • 运行通知条        │
├────────────────────────────────────────────────────────┴─────────────────────┤
│ .channel-bank (Surface 1 连续底板 · 12 声道等宽轨 + LFE 独立分隔槽)            │
│  [声道能量 7.1.4 · 12ch]   [削波汇总][清除削波]   [实时 | 10 分钟 | 1 小时]    │
│  [ L ][ R ][ C ][LFE|][Ls][Rs][Lrs][Rrs][Ltf][Rtf][Ltr][Rtr] (rAF 电平+峰值线) │
└──────────────────────────────────────────────────────────────────────────────┘
```

### 5.2 布局硬约束与响应式断点

- **CSS Grid 优先**：所有宏骨架使用 CSS Grid（`grid-template-rows: 44px minmax(0, 1fr) auto`），禁止 flexbox `calc()` 百分比拼凑，禁止 3 等宽特性卡片行。
- **视口与滚动安全**：使用 `min-height: 100dvh`（严禁 `100vh`）；`html, body` 统一 `overflow-x: clip`（严禁 `overflow-x: hidden` 破坏配置页 `.config-dock` 的 `position: sticky`）。
- **配置页双栏密度（`configuration.html`）**：最大宽 `1120px` 居中（较旧版 `920px` 释放空间以完整容纳 12 声道校准表与 EQ 图谱）；顶部采用紧凑 `44px` 顶栏 + 单行运行时状态条（不占巨型状态卡）；`实时生效` 与 `需重启会话` 分区通过清晰的左侧 `2px` 语义标线与简短标签区分，底部 `sticky` 提交坞始终锁定在可视底边。
- **全断点验证矩阵（`320 / 375 / 390 / 768 / 1024 / 1440px`）**：
  - `≥ 1200px`：完整桌面工作台，12 声道一字排开（`LFE` 右侧以 `1px` 竖线 + `12px` 间歇物理区隔，呼应声学低频非定向特性）。
  - `768px – 1199px`：检查器收窄至 `264px`；12 声道平滑折为 `6×2` 网格；配置页字段保持 2 列。
  - `< 768px`（含 `390×844` 与 `320px`）：单列垂直流（舞台 `min-height: 360px` → 紧凑检查器 → `4×3` 或 `3×4` 声道轨）；顶栏折叠为单行主标 + 模式分段 + 溢出抽屉，零水平溢出；表单输入框字号 `≥ 16px` 防止移动端自动缩放，全部触控目标 `≥ 44×44px`。

---

## 6. Motion, Kinetics & Signal Ballistics（动效物理与信号弹道分离）

融合 Chlora 的精准时序表与 `kkmfd` 的「反软绵到位」法则，Merula 将界面一切运动严格分为两类，**绝不混用**：

### 6.1 类 A：UI 结构与材质反馈（快出定型、可打断、禁 `transition: all`）

| 语义层级 | 时长 | 曲线 / 方程 | 适用对象与规则 |
|---|---|---|---|
| **即时状态锁（Command Lock）** | **`0ms`** | 瞬切 | 按钮 `:active` 按压态、`S/M/Ø` 与 `aria-pressed` 逻辑提交、EQ 频点拖拽跟随、内嵌工具主题切换（绝不让动画延迟音频控制） |
| **微反馈（Feedback）** | **`100ms`** | `ease-out` | 字色切换、图标描边明暗、表格行 hover 高亮 |
| **浮层显现（Reveal）** | **`140ms`** | `cubic-bezier(0.16, 1, 0.3, 1)` | 上下文菜单、Popover、离线浮卡显现（菜单仅动画 `opacity`） |
| **双向材质（Material）** | **`180ms`** | `ease`（声明于 base） | 直接拖调数值框 `7%/12%` 底色与阴影、`S/M/Ø` 亮灭底色、控件边框过渡（中途离开从当前进度平滑折返） |
| **抽屉与面板定型（Settle）** | **`240ms`** | `cubic-bezier(0.16, 1, 0.3, 1)` | 数据源抽屉、Wwise 回放条、`<details>` 展开与检查器切换（参考 `kkmfd` 无缓入陡峭缓出，到位利落无粘滞） |
| **主题全窗过渡（Theme）** | **`320ms`** | `cubic-bezier(0.4, 0, 0.2, 1)` | 仅在用户主动切换 `Obsidian ↔ Limestone` 时挂 `:root.theme-changing` 激活，平时为 `0ms`；高负载 WebGL 场景可降级瞬切 |

- **GPU 硬规则**：仅动画 `transform`、`opacity`、`clip-path` 与显式颜色属性；**严禁 `transition: all`、严禁 `ease-in`、严禁通用 `0.3s ease`、严禁任何闲置悬浮/呼吸循环动画**。
- **帧率无关 JS 积分**：所有 WebGL 相机惯性与 UI 平滑追踪强制夹紧 `dt = Math.min(rawDt, 1/30)` 并使用指数衰减 `1 - Math.exp(-k * dt)`。

### 6.2 类 B：实时声学信号弹道（Signal Ballistics · 与装饰动效彻底解耦）

- **电平表（12 声道 RMS / Peak）**：**立即删除旧版 `style.css` 的 `.meter-fill { transition: height .1s }`**！改由 `requestAnimationFrame` 直接驱动 `transform: scaleY(level)`（`transform-origin: bottom`，零重排），采用真实测量弹道：**快起音 `τ_attack ≈ 12 ms`、顺滑回落 `τ_release ≈ 280 ms` 指数滑动平均**，Peak Hold 保持 `800 ms` 后以 `18 dB/s` 回落，Clip 削波灯锁存直至人工点击 `清除削波`。
- **三维声场（30 fps 上限）**：继承现行架构的 `document.hidden` 停绘节能与脏标记零分配更新；瞬态光圈（Transient Aperture）遵循「高初速开启 + 指数收敛」，单帧最多展示 6–7 个最强瞬态；**严守 `kkmfd` 光敏红线：全屏或大面积高反差闪烁频率绝对限制在 `≤ 3 Hz`（声学 UI 默认零全屏闪烁）**。
- **`prefers-reduced-motion: reduce` 完整兼容**：将所有类 A UI 过渡与 WebGL 漂浮/瞬态扩散归零（100% 静态可读、无 `opacity: 0` 陷阱），**但严格保留类 B 实时电平表与削波状态更新**，确保声学监测功能不失效。

---

## 7. 三维观察台与核心业务表面升级蓝图（Surface-Specific Directives）

基于对 `d:\merula\docs\assets\spatial-audio-preview-hd.png` 与前端源码的像素级审计，明确两大核心页面的定向升级标准：

### 7.1 Spatial Observatory（`index.html`）——「乌鸫眼环声场观测仪」

1. **监听者中心几何重塑**：将旧版略显生硬的青色几何座椅线框替换为**精密声学参考标（Acoustic Reference Reticle）**——以极细 `1px` 哑光骨白头部方向锥标 + 水平耳轴短翼构成清晰的正前朝向（`0°`），外围环绕一条极克制的 **`1px` 眼环琥珀基准方位环（Orbital Azimuth Ring）**，标出 `0° / ±30° / ±90° / ±110° / 180°` 主刻度，一眼可读精确方位。
2. **三维坐标锚定与高度可读性**：为悬浮在空中的高度声道/动态对象增加极细的**垂直投影落线（Drop-Line，opacity `0.24`）**连接至地面网格投影点，彻底解决当前截图里“光点浮在空中难以判断前后与俯仰角”的定量盲区；`7.1.4` 理想扬声器位置以低饱和度中空几何节点标示（底层方框、顶层三角），活跃时仅按能量点亮。
3. **2D 凌驾 3D 刀刻 HUD（源自 `kkmfd` 判断 8 & 23）**：视口四角 HUD 读数（连接状态、帧率、视角切换、色标尺）放弃糊浊毛玻璃，改用高清晰 `--surface-scrim` 锐边信息条 + `1px` 边界；底部色标尺升级为带 **`−60 / −36 / −18 / −6 / 0 dBFS` 精确刻度线**的校准标尺。
4. **声道电平阵（Channel Bank）**：12 声道卡取消杂乱的青色外框，改为连续凹槽底板内的 12 条等宽仪器轨，顶部显示声道名（`L / R / C / LFE ...`），中部为 `0 dBFS` 顶线 + `−12 / −24 / −48` `1px` 刻度微线的 rAF 电平柱，底部固定预留 `−100.0` 等宽读数与 Peak 值，削波时仅该轨边框与顶部标牌切入 Cinnabar Vermilion。

### 7.2 Pipeline & DSP Configuration（`configuration.html`）——「零中断专业调音与路由台」

1. **统一视觉语言**：彻底合并旧版两套割裂配色，配置页共享完全一致的 Obsidian Plumage / Dawn Limestone 令牌、44px 顶栏与双字体栈。
2. **Parametric EQ 绘图舞台（Surface 2 零彩度）**：绘图背景切为绝对零色偏 `#0E0E0E`（浅色 `#EAEAEA`）；`0 dB` 基准线加粗为 `1px` 中性灰，频率纵线（`20 / 50 / 100 / 200 / 500 / 1k / 2k / 5k / 10k / 20k Hz`）采用极低对比微线；**总生效频响曲线（Effective Curve）采用 `2px` 眼环琥珀 `#E39E38`**，单通道局部曲线采用虚线中性骨白，前级偏置线采用细点线；拖拽频段手柄时直接跟手无 CSS 延迟，并附随锐利悬浮坐标读数（`1 240 Hz · +2.5 dB · Q 1.40`）。
3. **逐声道校准与测试音矩阵**：整合 `S / M / Ø`（支持纵列刷选）、直接拖调增益/延时框、单行测试音触发器与统一 `测试音状态条`；被修改尚未保存的行以左侧 `2px` 眼环琥珀竖线标识（取代旧版泛黄背景污染），静音或非 Solo 衰减行保持控件与测试按钮完整可读。
4. **分区 FFT FIR 卷积与输出链路**：以清晰结构分隔 `Inferno AoIP` / `ASIO` / `WASAPI (LSAC)` 路由，各协议配以 §2.5 的低彩度身份细竖标，折叠区采用简洁 `1px` 顶分割线与矢量旋转箭头（禁 Unicode `▸`）。

---

## 8. Drop-In Three-Tier CSS Token Architecture（即插即用三层令牌模板）

以下模板遵循 `@layer` 级联秩序与 `ui-design-taste` / `chlora-ui` / `test-contrast.js` 全部合同，可直接作为 `modules/visualization-frontend/tokens.css` 的单一真源：

```css
@layer reset, tokens, base, layout, components, stage, motion, utilities, overrides;

@layer tokens {
  :root,
  :root[data-theme="dark"] {
    color-scheme: dark;

    /* Tier 1 — Primitives (Obsidian Plumage & Orbital Amber) */
    --m-obsidian-950: #0b0a09;
    --m-obsidian-900: #0e0d0c;
    --m-obsidian-850: #161513;
    --m-obsidian-800: #1f1e1b;
    --m-neutral-900:  #0e0e0e; /* C = 0.000 zero-chroma stage */
    --m-neutral-850:  #171717;
    --m-bone-100:     #eae6df;
    --m-ash-300:      #aca79e;
    --m-ash-400:      #928d84;
    --m-ash-500:      #736f68;
    --m-ash-600:      #2b2926;
    --m-amber-500:    #e39e38;
    --m-amber-400:    #eeb050;
    --m-amber-300:    #f2be68;
    --m-amber-950:    #2b2112;
    --m-amber-ink:    #13110d;

    /* Tier 2 — Semantic Roles (Consumed by All Components) */
    --bg-canvas:             var(--m-obsidian-900);
    --bg-surface:            var(--m-obsidian-850);
    --bg-raised:             var(--m-obsidian-800);
    --bg-well:               var(--m-obsidian-950);
    --stage-ground:          var(--m-neutral-900);
    --stage-surface:         var(--m-neutral-850);
    --surface-scrim:         rgba(14, 14, 14, 0.86);

    --ink-primary:           var(--m-bone-100);
    --ink-secondary:         var(--m-ash-300);
    --text-muted:            var(--m-ash-400);
    --border-hairline:       var(--m-ash-600);
    --border-control:        var(--m-ash-500);
    --border-control-active: #918b81;

    --accent:                var(--m-amber-500);
    --accent-hover:          var(--m-amber-400);
    --accent-ink:            var(--m-amber-ink);
    --accent-surface:        var(--m-amber-950);
    --text-on-active:        var(--m-amber-300);

    /* Semantic Audio & Signal Isolation */
    --status-live:           #5cc49a;
    --status-warn:           #e6b55a;
    --clip-text:             #ff928b;
    --clip-border:           #e5534b;
    --clip-surface:          #231212;
    --clip-badge-bg:         #311616;
    --state-solo-bg:         #e8c366;
    --state-solo-ink:        #18150d;
    --state-mute-bg:         #d65a54;
    --state-mute-ink:        #170c0b;
    --state-polarity-bg:     #6fa3c7;
    --state-polarity-ink:    #13110d;

    --meter-low:             #5e5b55;
    --meter-mid:             #8c877e;
    --meter-high:            #d5cec0;
    --meter-peak:            #f0ece4;
    --meter-peak-lfe:        #c99f57;
    --meter-peak-clip:       #e5534b;
    --meter-zero-line:       #8e8980;

    /* Backend Protocol Identities (Perceptually Balanced, Zero Violet) */
    --proto-asio:            #6fa3c7;
    --proto-aoip:            #7bc0a3;
    --proto-wasapi:          #c9a25b;
    --proto-lsac:            #c98b7c;

    /* Tier 3 — Typography, Geometry & Motion */
    --font-ui:   "Space Grotesk", "Noto Sans SC", "Source Han Sans SC", "PingFang SC", "Microsoft YaHei UI", sans-serif;
    --font-mono: "JetBrains Mono", "Cascadia Mono", Consolas, monospace;
    --text-brand:   1.125rem;
    --text-heading: 1.125rem;
    --text-body:    0.9375rem;
    --text-sm:      0.8125rem;
    --text-micro:   0.75rem;

    --topbar-h:     44px;
    --inspector-w:  304px;
    --ctl-h:        28px;
    --ctl-h-sm:     24px;
    --radius-ctl:   4px;
    --radius-panel: 6px;

    --motion-feedback: 100ms;
    --motion-reveal:   140ms;
    --motion-material: 180ms;
    --motion-settle:   240ms;
    --motion-theme:    0ms;
    --ease-out-sharp:  cubic-bezier(0.16, 1, 0.3, 1);
    --ease-material:   ease;
  }

  :root[data-theme="light"] {
    color-scheme: light;
    --bg-canvas:             #f3f1ec;
    --bg-surface:            #faf9f5;
    --bg-raised:             #e8e5dd;
    --bg-well:               #dfdcd3;
    --stage-ground:          #eaeaea;
    --stage-surface:         #f4f4f4;
    --surface-scrim:         rgba(250, 249, 245, 0.90);

    --ink-primary:           #1d1c19;
    --ink-secondary:         #54514b;
    --text-muted:            #615d56;
    --border-hairline:       #d4d0c7;
    --border-control:        #77736b;
    --border-control-active: #524e47;

    --accent:                #9e5a08;
    --accent-hover:          #844a05;
    --accent-ink:            #faf9f5;
    --accent-surface:        #f3e5ce;
    --text-on-active:        #6e3d03;

    --status-live:           #1e6f50;
    --status-warn:           #9e5a08;
    --clip-text:             #a8241f;
    --clip-border:           #c4342f;
    --clip-surface:          #faeaea;
    --clip-badge-bg:         #f5d7d5;
    --state-solo-bg:         #e8bc52;
    --state-solo-ink:        #1f1807;
    --state-mute-bg:         #b83b35;
    --state-mute-ink:        #faf9f5;
    --state-polarity-bg:     #2c6287;
    --state-polarity-ink:    #faf9f5;

    --proto-asio:            #2c5e80;
    --proto-aoip:            #26664d;
    --proto-wasapi:          #875c16;
    --proto-lsac:            #8a4c3e;
  }

  :root.theme-changing {
    --motion-theme: 320ms;
  }

  @media (prefers-contrast: more) {
    :root,
    :root[data-theme="dark"] {
      --text-muted:            #e8e4dc;
      --text-on-active:        #ffe0a3;
      --border-control:        #b5b0a6;
      --border-control-active: #f2be68;
      --surface-scrim:         rgba(14, 14, 14, 0.94);
      --clip-text:             #ffd4d1;
      --clip-border:           #ffb0ab;
      --meter-peak:            #ffffff;
      --meter-peak-lfe:        #fff0c2;
      --meter-peak-clip:       #ffd4d1;
      --meter-zero-line:       #eae6df;
    }
  }
}
```

---

## 9. Anti-Patterns & Quality Gates（严格禁令与自动化验收门禁）

### 9.1 硬性反模式清单（违反任意一条即视为设计退化）

- **色彩禁令**：禁用纯黑 `#000000` / 纯白 `#FFFFFF` 作常规底板或正文；禁用未提示的紫/靛 AI 辉光（OKLCH `H 275°–330°`, `C > 0.10`）；禁用旧版青绿暗色模板（`#0b1015` + `#4fd1a5`）；禁用暖灰与冷蓝灰混用；禁用状态小圆点外发光 `box-shadow`；禁用用品牌琥珀绘制削波警报或常态电平条。
- **版式与视觉噪音禁令**：禁用营销型 Hero 横幅或 50/50 宣传首屏；禁用所有 `.eyebrow` / `.kicker` 全大写眉标与 `LABEL // 01` 伪工业前缀；禁用标题旁非交互胶囊标签；禁用卡片内嵌套带边框子卡片；禁用分散按钮墙（必须用连体分段/Tab/开关）；禁用 Emoji 与 Unicode 控制符（`↺`/`Ⅱ`/`⛶`/`▸`/`×`）替代矢量 SVG；禁用具象鸟类或羽毛装饰图标。
- **排版禁令**：禁用超过 2 套字体族；禁用 `Inter`、`Roboto` 或任何衬线体进入软件控制台；禁用首屏 `< 13px` 文字与全站 `< 12px` 文字；禁用中文负字距（`letter-spacing < 0`）与伪粗/伪斜体（`font-synthesis` 须为 `none`）；禁用 ASCII `-` 充当声学负号；禁用在生成的 UI 文本中使用中文/英文破折号（`—`）或AI 营销陈词（“赋能”、“无缝”、“沉浸式革新”等）。
- **交互与动效禁令**：禁用 `transition: all`、`ease-in`、通用 `0.3s ease` 与闲置悬浮循环动画；禁用 CSS `transition: height` 驱动实时电平表；禁用 `<input type="number">` 浏览器默认微调箭头；禁用 `parseFloat` 或对自由键入越界值的静默夹值；禁用无 `:focus-visible` 替换的 `outline: none`；禁用对含固定定位子菜单的右键菜单施加 `transform`；禁用 `100vh` 与 `html { overflow-x: hidden }`；禁用圆形旋转加载器与 `window.confirm()`/`prompt()`；禁用 `> 3 Hz` 高反差闪烁。

### 9.2 七项客观验收门禁（Merula UI Quality Gates M1–M7）

任何针对 `modules/visualization-frontend/` 的视觉或交互改动，交付前均须逐项通过以下 7 道门禁（分层报告，低层自动化不可替代实机双视口目检）：

| 门禁 | 检查内容与量化阈值 | 验证入口 |
|---|---|---|
| **M1 · 对比度与高对比合同** | Dark / Light 全表面正文 `≥ 7:1`、次/弱化墨 `≥ 4.5:1`、控件边框 `≥ 3.0:1`；`prefers-contrast: more` 全项 `≥ 7.0:1`；`forced-colors` 完整覆盖 | `node modules/visualization-frontend/test-contrast.js` |
| **M2 · Token 纯净度与反 AI 味静态审计** | 零 `#000000` 常规底、零紫靛 AI 辉光、零暖冷灰混用、零 `Inter`、零 `transition: all`、零 `.eyebrow`、零 Emoji | `ui-design-taste` `audit_ui_tokens.mjs` |
| **M3 · 离线功能与双语合同** | `en` / `zh-CN` 模板键值 100% 对应，配置模型、EQ、校准与无障碍测试全绿，无外部网络字体/CDN 请求 | `cd modules/visualization-frontend && npm run test:offline` |
| **M4 · 数值事务与键盘无障碍** | 直接拖调 `3px` 死区、`Shift` 精调、双击归零、`Escape` 回滚、非法键入恢复原值、四轨 `:focus-visible` 与 `click → Tab → Enter/Space → Esc` 全通 | 交互测试 + 键盘实操核验 |
| **M5 · 信号弹道与降动效隔离** | 电平表纯 rAF `transform: scaleY`（无重排、无 CSS height 过渡）；`prefers-reduced-motion: reduce` 下 UI 零动画且 100% 可读，实时电平与削波保持工作；全屏高反差闪 `≤ 3 Hz` | DevTools Performance + Reduced Motion 实测 |
| **M6 · 双视口与全断点防溢出** | 实机本地服务（`serve.py` / Zig Web Host）检视桌面首屏、滚动折叠区及 `320 / 375 / 390 / 768 / 1024 / 1440px`，零横向溢出、顶栏单行不挤压、2D HUD 与 3D 声场零糊边碰撞 | 本地预览双视口截图审计 |
| **M7 · 仓库基线与清点规范** | 若纳入 Git 追踪，必须同步刷新 `docs/core-source-manifest.json` 的 LF SHA-256 并通过 Markdown 编码及仓库完整性校验 | `python tools/Check-MarkdownEncoding.py .` & `python tools/ci/Verify-Candidate.py` |
