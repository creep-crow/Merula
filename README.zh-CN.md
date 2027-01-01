# Merula
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

[English](README.md) · 简体中文

Merula 是 Windows 多声道空间音频回放和扬声器校准工具。它接收空间音频对象和 PCM 输入，让你在同一播放会话中核对接线、调节各声道并比较预设。

[用户手册](docs/user-guide.zh-CN.md) · [构建指南](docs/build.md) · [版本与对应源码](https://github.com/creep-crow/Merula/releases) · [许可与来源](LICENSING.md)

## 播放中调音

- 通过粉红噪声、白噪声或正弦信号检查声道。可逐声道静音、反相或临时独听。试听前先调低音量。
- 调节全局和逐声道参量 EQ，每组最多 16 段。支持导入部分 REW 和 Equalizer APO 滤波文本指令。
- 在未启用 LSAC 时，ASIO、AoIP 和双耳 WASAPI 输出均支持 48 kHz 多声道 FIR 卷积，每声道最多 65,536 个抽头。
- 在配置页保存和切换预设。兼容的 DSP 调整可实时应用，改变输出设备、布局等设置后需重启会话。

## 版本与数据

当前分支使用 Merula 品牌。旧版 NativeSpatialPipe 预览包保留历史名称，不能代表本分支功能。请按构建指南准备开发环境。Windows 构建 ZIP 是开发者预览包，依赖外部运行环境。请在空目录中使用，勿覆盖原版安装。

托盘程序为 `Merula.exe`，默认配置在 `%LOCALAPPDATA%\Merula`。首次启动不会导入原项目设置。需要复用校准时，请通过配置页导入并核对设备路径。切换产品前先结束另一程序的音频会话。

## 体验空间音频可视化

无需配置音频设备，即可查看模拟声场中的音频对象和声道电平。在包含 `modules` 和 `contracts` 的源码目录中，用 Python 3 启动只读预览服务。

```powershell
python .\modules\visualization-frontend\serve.py
```

用浏览器打开[演示页面](http://127.0.0.1:8870/#demo)。演示使用模拟数据，不会启动音频捕获。体验结束后，在终端按 Ctrl+C 停止服务。

配置好运行环境后，可从 Merula托盘菜单选择**打开网页界面**或**配置**。观测页面默认连接实时数据源，后端不可用时会显示连接状态。配置页支持在播放时应用部分 DSP 设置，并显示当前生效的配置。

## 音频处理与输出

| 环节 | 功能与使用条件 |
| --- | --- |
| 捕获与渲染 | 支持 44.1、48 和 96 kHz PCM 输入，渲染端统一使用 48 kHz。扬声器路径将支持的扩展声床折叠为 7.1.4。Croksor 可使用[带 Merula OLR 补丁的 ROAR 1.2.1](modules/croksor/README.md#roar-speaker-rendering)，也可选用独立的 LIRA 后端。 |
| [双耳耳机](modules/binaural-renderer/README.zh-CN.md) | 通过 WASAPI 或 ASIO 双声道输出，选择参考串音、动态房间或实测控制室。播放时可切换耳模和房间文件，也可[连接头部追踪器](docs/user-guide.zh-CN.md#头部追踪与重复空间化)。实测范围和待测硬件见[验证记录](docs/binaural/VALIDATION.md)。 |
| ASIO | 需安装设备厂商驱动。时钟跟踪会处理缓冲欠载，进入静音和恢复输出时会平滑调整增益。 |
| Inferno AoIP | 需按网络环境配置接收端订阅。自适应重采样可补偿收发端之间的时钟偏差。 |
| WASAPI | 实验性的 LSAC 路径使用与回放环境匹配的测量滤波器，将 7.1.4 声道渲染为立体声。独占模式支持 128–1920 帧的周期。 |
| 输出处理 | 限幅器使用真峰值检测。转换为 16 位整数输出时会加入 TPDF 抖动。 |

更多细节见[路由设置](docs/user-guide.zh-CN.md)、[LSAC 使用条件](docs/lsac-adapter.md)和[运行时架构](docs/runtime-details.md)。

## 从源码构建

按 [Windows 构建指南](docs/build.md)准备指定版本的依赖，在 Windows x64 下使用 64 位 Python，从仓库根目录运行以下命令。

```powershell
./tools/Build-Product.ps1 -Python (python -c "import sys; print(sys.executable)") -MediaFoundation -PcmCapture -BrowserIdentity -Wasapi
```

调度器和网页资源位于 `build/nsp-product`，Merula 位于 `build/fsa-integration/bin`。请保留源码树及准备好的依赖目录。浏览器身份识别功能从 `PATH` 或 `-NodeExe` 指定的位置查找 Node.js。可选的 `-WasapiUpmix` 构建需要 OpenVINO。推理模型与 LSAC 测量滤波器需另行准备。

![Merula 项目架构](docs/assets/architecture.svg#gh-light-mode-only)
![Merula 项目架构](docs/assets/architecture-dark.svg#gh-dark-mode-only)

## 项目来源与许可

Merula 基于 [BestGreed/NativeSpatialPipe](https://github.com/BestGreed/NativeSpatialPipe) 开发，由 creep-crow 和贡献者独立维护。组合程序按 [GNU GPL 第 3 版](COPYING) 分发。原有 Apache-2.0 代码和第三方组件保留各自许可。详见[许可范围](LICENSING.md)、[署名](NOTICE)、[修改记录](MODIFICATIONS.md)和[第三方声明](THIRD_PARTY_NOTICES.md)。
