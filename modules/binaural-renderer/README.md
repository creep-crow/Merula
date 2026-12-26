# Merula 双耳渲染器

在播放配置中选择双耳渲染和双声道 WASAPI 或 ASIO 输出。空间输入、设备输出和校准是三个独立环节。输入侧的 7.1.4 预设不限制 Windows 扩展床声道，输出侧只接受 L、R 两个校准通道。LSAC 保留为独立的笔记本扬声器路径。请避免在耳机端再次启用空间化处理。

## 数据与时序

- `SceneFrame` 接收平面 PCM。内部时基为 48 kHz，每个引擎固定块长 1–4,096 帧，Croksor 通常使用 480 帧。每个对象的 `slot_id` 与 `generation` 共同标识连续音源。已加权的数据使用单位增益。
- 物体的原始位置按 Windows 右、上、后排列。`HeadPose` 按右、前、上使用单位四元数和米制平移。床位置只旋转。正方位角朝左。ITD 取右耳延迟减左耳延迟，正值表示左耳先到。
- 单独的 `.1` 通道可经 `SceneFrame.lfe` 或 `BedChannel::LowFrequency` 提供一次。它不参与空间化、房间、交叉馈送或响度匹配。渲染后以相同增益加入左右声道，随后通过用户的输出处理。
- 三种模式的非 LFE 信号以头中心 48 帧为时间参考。房间文件自带的更长前置延迟予以保留。首次切到长延迟矩阵时，旧路径在预热期间继续发声，随后用 960 帧正弦与余弦权重切换。同相节目叠加的中点可能比单路高约 3 dB。输出限幅器的前瞻另外计时。
- 文件、FFT 计划、房间能量与延迟在控制线程准备。双耳配置只接受本地常规文件，SOFA 和 BRIR 读入上限为 128 MiB。切换文件需要重建会话。`update` 只接受已经准备好的配置。非法场景不会推进滤波器和淡化状态。

## 模式与验收

| 模式 | 使用范围 |
|---|---|
| `crossfeed` | 左右和信号保持不变，通过差声道调整低频串音。 |
| `hybrid` | 直接使用原始对象坐标、床和独立低频通道。具体算法及已验证范围见[阶段记录](../../docs/binaural/VALIDATION.md)。 |
| `brir` | 由宿主提供预先准备的房间矩阵。当前 WAV 的四路顺序为 LL、LR、RL、RR，前一个字母表示输入。无效矩阵会在启动时被拒绝。 |

在仓库根目录按 [AGENTS.md](../../AGENTS.md) 准备工具链并执行静默测试。

```powershell
./tools/ci/Test-Candidate.ps1 -Python (python -c "import sys; print(sys.executable)") -Suite Binaural
```

跨层集成还需构建产品并运行 `-Suite All`。参阅[接口与测试契约](../../docs/binaural/FOUNDATION-HANDOFF.md)、[C ABI 说明](../croksor/README.md)及[阶段规格](../../docs/binaural/ARCHITECTURE.md)。离线结果不能代替硬件时延测量或受控盲听。
