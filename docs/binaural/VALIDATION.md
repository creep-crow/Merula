# Merula 双耳引擎验证记录

本页记录实现证据。阶段要求见[架构 §7–8](./ARCHITECTURE.md)与[工程交接 §1.2、§4–5](./FOUNDATION-HANDOFF.md)。[审计 §4](./PHASE0-AUDIT-AND-SOTA-UPGRADE.md)中的缺陷对应历史版本 `2576ba1`。复测时先记录检出的 Git 提交和夹具版本，再对照这里的条件。每项数字只适用于列出的路径和刺激。

| 阶段 | 本次状态 | 证据范围 |
|---|---|---|
| P0 | 本地工程回归通过 | 产品构建、全套隔离回归、静态检查与清单通过。下列外部依赖警告、受限用例和测量边界单列。远程结果以对应提交的 Actions 记录为准。 |
| P1 | NOT READY | 需要在 P0 后检查真实数据、Path A、Path B 和 G1–G5。 |
| P2 | NOT READY | 需要动态房间、多通道 BRIR、头追和端点实测。 |
| P3 | NOT READY | 需要个性化、五次佩戴校准、可访问性和受控盲听。 |

## P0 · 基础可靠性

复测实现为 `705a09640eb9c73c0de01dc00a9e7dcb350e4d8a`。新增的 [DLL 回归](../../modules/croksor/test_binaural_output.py)直接加载同版产品，测试时使用内存接收器。Windows x64，Rust `1.97.1-x86_64-pc-windows-gnullvm`，Zig 0.13.0。未播放声音，未切换设备。

| 检查 | 观察结果 |
|---|---|
| 静态与源清单 | Ruff 检查与格式、61 个 JS/MJS 语法、Markdown 编码、18 项工具测试、10 项 ABI 测试、默认及手动钩子通过。1,010 个清单项，零问题。 |
| Windows lint | 6 个 Rust 目标、Zig 与 PowerShell 通过。项目代码按 `-D warnings` 检查。上游 `aom-roar` 仍输出 4 条未使用代码警告。 |
| 产品 | `Build-Product.ps1 -MediaFoundation -PcmCapture -BrowserIdentity -Wasapi` 与 480 帧 half-hop FreeSurround 构建成功。原生接收器 25 项通过，启用 AoIP 的 Croksor 库 307 项通过、2 项忽略。产品 DLL 的 SHA-256 为 `39939068cbfe1e0e4823821f6c99035b8304b52427f7ef878505a7dec37dbd4b`。 |
| 隔离契约 | 非 AoIP 的 Croksor 库 300 项通过、2 项忽略，双耳 61 项，LSAC 16 项，媒体解码 16 + 70 项通过。Zig 设备工作线程提供模拟 DLL 后 15 项通过。调度器 24 项通过，1 项需提升权限的 ACL 用例在本地跳过。 |
| 完整回归 | `Test-Candidate.ps1 -Suite All` 退出码为 0。模拟 WASAPI、ASIO、SRC、捕获恢复、空间渲染、FreeSurround、WebHost 和打包契约均通过。Python 回归含管线 58、遥测 46、Croksor 17、EDID 15、可视化契约 16 项。前端 24 个离线脚本与浏览器标识原子写入通过。 |

以上不同构建会重复覆盖同一行为，不将计数相加。Croksor 两个忽略项为独立网络性能基准，以及需要 Joint 运行库、模型和滤波器的回退测试。构建还包含上游或测试夹具诊断，不将构建通过写成所有依赖零警告。审计所列的 Windows 失败来自[旧版本构建](https://github.com/creep-crow/Merula/actions/runs/52015020710)的两项导出计数断言，原来的 10 项为整个 Croksor Python 套件。

[首轮远程 Windows 回归](https://github.com/creep-crow/Merula/actions/runs/52027469124)在临时目录的 4 个文件用例失败。本机将 `TEMP`、`TMP` 指向实际 8.3 目录别名后复现同样的 4 个失败。修复后只允许与卷实际分配的别名逐级匹配，仍检查完整文件名、单链接、重解析点和原句柄。短目录和混合拼写新增 2 个测试，63 项双耳测试在同一短路径下通过。长路径与最终远程结果另行核对。

### 1. 场景和输出

- 160 个动态对象与 17 个 Windows 床声道可由多个输入合并。单个原始捕获包仍限 160 条记录。17 个床声道包含 16 个方向和 1 个独立低频通道。PCM 另外保留 5 个位置。缺失的未知位跳过后，接收器会在动态对象换槽时补回其有效坐标。新来源、租约或对象不能继承前一对象的位置。
- [T1–T9](../../modules/binaural-renderer/tests/phase0_contracts.rs) 共 24 项，另有 20 项库测试、12 项[滤波器测试](../../modules/binaural-renderer/tests/filters.rs)和 5 项[模式对齐测试](../../modules/binaural-renderer/tests/mode_alignment.rs)。覆盖带符号的错位脉冲、跨块尾音、单帧换代、极端坐标后的正常帧、THD、扫频、响度和分配计数。六方向 SOFA 为合成夹具，14 样点脉冲偏移与 1.5 样点元数据共同给出耳间时差。对称参考的中矢面 ILD 小于 0.01 dB，不能要求真人耳形严格对称。
- 在 48 kHz、480 帧、同源非相关粉噪下，T8 三模式依次测得 −27.184、−26.781、−26.619 LUFS。启用静态匹配后依次为 −27.184、−26.927、−26.966 LUFS，最大差由 0.566 LU 降至 **0.257 LU**。该试验使用已知交叉回声矩阵，实际用户的 BRIR 需单独测量。P0 保留输出卷积器的 L1 和长度约束。密集长尾及多方位房间留在 P2。
- 三模式的非 LFE 信号以头中心 48 帧为公共时间参考。首次启用前置静音更长的房间时，原路径保持到房间预热完成，再做 960 帧等功率切换。检查中途撤销、再启用、同相叠加与反相凹陷。离散 LFE 在混合末端加入一次，不随淡化权重相加而翻倍。
- 复现了限幅器从 480 帧前瞻热切到 48 帧时，旧抽头在 0 ms 释放下越过 −1 dBTP、达到 +1.46 dBTP 的问题。修正后用 12 kHz、幅度 0.84 的 180 帧同相突发，检查前瞻 480 → 48/96/240/480 帧、释放 0/1/50 ms、输入起点 0/432 两档共 **24 组**。首帧、左右声道、排空长度和 BS.1770 附录 2 的 4× 重建均通过。原始起点下最差 −1.224 dBTP，补偿渲染延迟后正好落在淡出首帧的 9 组变更为 −1.342 dBTP。此处测点在设备 SRC 前。未覆盖任意节目、禁用限幅器或全链路 G7。

### 2. 接口与实时性

- [符号清单](../../modules/croksor/abi-exports.json)、Rust、Zig 查找和产品 DLL 对齐。47 个核心导出，含 AoIP 的产品为 57 个。比审计快照多一个能力查询，旧 DLL 缺少时不使用联合重载或扩展床。四个双耳操作覆盖空指针、尺寸、配置失败及异常隔离。调用方仍须提供有效内存和活句柄。
- 先在控制线程验证并准备全部改动，再提交同一版本的 DSP、卷积和双耳参数。准备失败时保留上一份配置。渲染和输出写入各自在块边界取用，已排队的音频会产生时间差。回归覆盖连续保存、失败后恢复、会话状态文件写入失败、启动失败、无输入关机和小池长尾排空。
- T9 在 1,000 块满场、头姿、模式和配置压力测试中统计到渲染核心 **0 次堆分配、0 次释放**。该计数不测互斥锁等待。管线还有队列等待、首次输出绑定和结束排空，不能据此宣称整条管线无锁。
- [静态栈检查](../../tools/ci/Check-BinauralStack.py)读取 x64 发布 DLL 的符号、反汇编和 PE 展开信息。旧版仅一个解码帧已达 20,560 B。新构建中，含线程入口与项目工作函数的普通入口最长同时存活链为 **9,216 B**，统一入口为 **9,728 B**，均低于 16,384 B。仅 `process_block` 及其被调函数为 1,952 B。测量不包括入口轮询、独立写入线程、外部运行库、系统或 FFT 帧。这些数值适用于本次编译的已追踪路径，不能代替整线程运行时水位。

### 3. P0 计时基线

Intel Core Ultra X7 358H，Windows x64，进程固定逻辑处理器 2，单渲染线程。用 [measure_spatial](../../modules/binaural-renderer/examples/measure_spatial.rs) 的 release 构建，48 kHz、480 帧、K=16、160 对象与 17 床，关闭房间。预热 256 块，每组计时 2,000 块。只对 `process_block` 计墙钟时间，输入生成和姿态发布在计时区间外。P0 使用双抽头对称参考及逐源投影，阶数参数没有形成真实 16/25 路解码开销。移动组每次出现 766 次对象路由标志变化。

| 首轮工况 | 均值 ms | P50 | P95 | P99 | P99.9 | 最大 ms | ≥2 ms | ≥10 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 3 阶参数，静止 | 1.046 | 1.010 | 1.098 | 1.270 | 2.277 | 42.428 | 4 | 1 |
| 3 阶参数，移动 | 1.058 | 1.018 | 1.120 | 1.496 | 5.344 | 24.625 | 12 | 2 |
| 3 阶参数，移动与转头 | 1.057 | 1.024 | 1.181 | 1.689 | 2.933 | 5.401 | 13 | 0 |
| 4 阶参数，静止 | 1.045 | 1.020 | 1.133 | 1.505 | 2.969 | 3.408 | 8 | 0 |
| 4 阶参数，移动 | 1.097 | 1.018 | 1.190 | 3.070 | 3.724 | 19.374 | 50 | 2 |
| 4 阶参数，移动与转头 | 1.053 | 1.021 | 1.117 | 1.394 | 3.297 | 16.076 | 14 | 1 |

两轮均有并发负载。首轮 12,000 块中 101 块达到 2 ms，6 块达到 10 ms。第二轮均值为 1.063–1.320 ms，216 块达到 2 ms，40 块达到 10 ms，最慢为 52.441 ms。计时受调度和并发任务影响，保留全部离群块。两轮均不能证明 P1 的逐块时限。

### 4. 复现

按[工程交接 §5](./FOUNDATION-HANDOFF.md)运行全部检查。以下命令重放模拟驱动、真实 DLL 的内存输出及基准。固定处理器时在独立 PowerShell 进程内设置亲和性，只影响该会话和其子进程。

```powershell
python tools/asio-output/Test-ControlWorker.py
$env:NSP_ASIO_CONTROL_TEST_DLL = (Resolve-Path build/dev16-n05-control/NSP.AsioOutput.Fake.dll).Path
python -m unittest discover -s modules/croksor -p test_binaural_output.py -v
cargo +1.97.1-x86_64-pc-windows-gnullvm build --release --locked --offline --manifest-path modules/binaural-renderer/Cargo.toml --target-dir build/ci-test/spatial-measure --example measure_spatial
$process = [System.Diagnostics.Process]::GetCurrentProcess()
$process.ProcessorAffinity = [IntPtr]4
$exe = 'build/ci-test/spatial-measure/release/examples/measure_spatial.exe'
foreach ($order in 3,4) {
    & $exe --blocks 2000 --order $order --direct 16 --static --fixed-head
    & $exe --blocks 2000 --order $order --direct 16 --fixed-head
    & $exe --blocks 2000 --order $order --direct 16
}
```

### 5. P0 上游借鉴维护加固复测

合入基于 `905fc9d`（已快进同步 `origin/main`），顺序合入三轨道提交并完成集成收口：
- 轨道 1（`2fbacf6`）：移植 Win11 AppX `audiodg.exe`/`Audiosrv.dll` 配对身份表（`ef34866`）与离线单测 `first_party_player_identity_test.cpp`，保持 Merula 单位 0 dB 捕获增益（不引入上游 `38a027d` 固定衰减）。
- 轨道 2（`1a33aa1`）：移植无损配置文档解析（`config_document.zig` 拒绝重键、深度上限 128、`.number_string` 保真）、原子写锁与冲突保护（`config_file.zig`、`.web.lock` `WriteLock`、`publishIfMissing`、`RevisionConflict`）、按后端/模块开关隔离休眠草稿（`desktop_playback.zig`、`media_foundation.zig`）、WebHost `.raw` 透出与前端 `repairError` 安全模式（`efc3439`/`1fc2d36`/`5d167ea`/`902f9d3`），保留 `parseConfined()`、`module_guard`、v4 原子热重载与直接 IPC 缓存。
- 轨道 3（`5e6bb09`）：移植 `aoip_resident.zig` 双锁交接（`startup.lock`/`resident.lock`/`reuseOrRetire` 精确 PID+创建时间等待，`64bf268`）与 AoIP 备机诊断（`preS24Peak`/`clippedSamples`、16-word `first_error` 预中止快照、单流慢恢复隔离遥测及 3 个 `nsp_aoip_standby_{levels,slow_flows,first_error}_v1` 导出，`3ff0250`），保留 AVX2+FMA 96-tap Kaiser-sinc PI-ASRC、轮次感知淘汰回退、`status_v2` 与 `configFingerprint` 自动重启。
- 集成收口：在 `aoip_resident.zig:startFor()` 接入 `desktop_playback.wantsAoip()` 短路及回归测试，修复 `aoip.rs` 测试目标 `clippy --tests` 多余 `mut`，同步 `MODIFICATIONS.md`、`FOUNDATION-HANDOFF.md` 与 `docs/core-source-manifest.json`。

实测环境：Windows x64（非提权终端）、Rust `1.97.1-x86_64-pc-windows-gnullvm`、Zig `0.13.0`、未播放到物理音频设备。

| 检查 | 观察结果 |
|---|---|
| Windows 原生 lint | `Lint-Windows.ps1` 通过：6 个 Rust crate（`rustfmt` + 离线 `clippy --tests -D warnings`，`croksor` 启用 `--features aoip-output`）、Zig 格式化与第一方 PowerShell 语法全绿。上游三方依赖仍有 `aom-roar` 4 / `searchfire` 3 / `inferno_aoip` 67 条既有警告。 |
| 产品与组件构建 | `nsp_native_receiver` 25/25、`pcm-capture` 全套（含 `first_party_player_identity_test.cpp` 与 0 dB `test_multi_capture`）、`WASAPI`、`nsp_croksor.dll`（SHA-256 `e729a9bad80230a2125882571e5163b346c9b5a926426a2aae5cce9845e6cd02`）、`merula-scheduler.exe`、`Merula.exe` 与 480 帧 half-hop `FreeSurround` 均构建并验证通过。Media Foundation 已构建全部二进制并通过 `NspMixerTest`/`NspQueueTest`/`NspRecoveryTest`；既有 `NspStagingSecurityTest.exe`（`aa2505b`，本轮未改）需提权令牌，本地 `elevated=0` 在受保护 `Administrators:F` 暂存目录按预期报 `rc=25`（`ERROR_ACCESS_DENIED`）。 |
| Croksor ABI 与 AoIP 套件 | `Check-AbiExports.py --features aoip-output` 验证 **47 个核心 + 13 个 `aoip-output` = 60 个导出**、`removedExports: 12`、`problems: []`；Croksor Python 套件 `21/21` 通过；`cargo test --lib` 非 AoIP `311 passed; 2 ignored`，`--features aoip-output` `319 passed; 2 ignored`。 |
| `Test-Candidate.ps1 -Suite All` | 退出码 `0`。`Check-BinauralStack.py`：`process_block` 含被调 `1,952 B`，`process_into` 含工作线程 `9,712 B`，`process_unified` 含工作线程 `10,224 B`（均 `< 16,384 B`）。Zig 调度器全套单测通过（含 `aoip_resident` **14/14**、`desktop_playback_tests` **56/56**、`backend` **36/36**、`control` **36/36**、`host` **20/20**、`media_foundation` **6/6**、`module_guard` **2/2**、`pcm_window_identity` **7/7**、`primary_election` **7/7**）。`Test-Scheduler.py` 25 通过、1 项提权 ACL 跳过；`Test-WebHostUser.ps1` `37/37`（`en`/`zh`/`fr`）；`LsacAdapter` 17、`Binaural` 63、`MediaFoundationDecoder` 16 + 70、`Wasapi`/`SincResampler`/`NativeCapture`/`Asio`/`SpatialRenderer`/`FreeSurround` 全绿；Python 套件 `pipeline-init` 63、`telemetry` 55、`croksor` 21、`edid-probe` 15、`visualization-contract` 19、`tools/ci` 28；前端离线套件（1,036 对 i18n 键 / 913 引用、776 对 WCAG 对比度、`repairError` 安全模式）与 `atomic-file.test.mjs` 全绿。 |
| 静态检查与源清单 | `ruff check` 与 `ruff format --check`（198 文件）、`Check-MarkdownEncoding.py`（87 文件零告警）、`pre-commit run --all-files` 与 `Verify-Candidate.py`（1,055 个清单项、`problems: []`）均通过。 |

## 证据边界

用 `git rev-parse HEAD` 标记结果，保存实际命令、测试数、失败项和未运行项。对算法使用合成夹具、对许可明确的实测文件做离线回放分析、在硬件上做端到端测量和完成受控盲听是四类不同证据。P1–P3 的实验目标和商业产品对比不能据此直接宣称达标。
