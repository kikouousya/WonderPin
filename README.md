# WonderPin

WonderPin 是一个面向 Windows 的高交互贴图与截图工具，融合了参考板管理、截图标注、OCR/条码识别、多 Layout 持久化以及与 Wanderer 的联动能力。

## 核心能力

- 贴图管理
  - 从剪贴板/文件/文件夹/拖拽导入内容
  - 多选、分组、布局排列、过滤效果、透明度与裁剪控制
  - 文本贴图编辑与组内操作
- 截图与标注
  - 多屏截图、元素框选、自由框选
  - 标注工具（图形、画笔、文字、模糊等）
  - 截图结果快速贴图或复制
- 识别能力
  - OCR（Windows OCR / Paddle OCR）
  - 二维码/条形码识别
- 组织与持久化
  - 多 Layout 根目录注册
  - 文件夹树切换与资源同步
  - 自动保存和撤销/重做
- 外部联动
  - 通过命名管道与 Wanderer 互通素材和状态

## 项目结构

- src/main.rs: 应用入口、初始化与主循环
- src/config.rs: 配置模型与加载保存
- src/sticker/: 贴图核心数据、视图、分组、媒体、合成器
- src/capture/: 截图、元素检测、OCR、识别与渲染
- src/drawing/: 标注工具抽象与实现
- src/components/: 右键菜单、可编辑文本、文件夹树、图标与提示
- src/ui/: 托盘、设置窗口、调试窗口
- src/utils/: 热键/剪贴板/焦点平台层、文件监听、本地化、Wanderer API
- data/: 默认布局、本地化、OCR 模型等运行时资源
- docs/: 架构与需求文档

详细架构请参考 docs/ARCHITECTURE.md。

## 环境要求

- Windows 10/11
- Rust 工具链（建议 stable）
- 支持 Win32 API 的本地构建环境

说明：项目大量依赖 Windows API（窗口、热键、托盘、截图与命名管道），当前主要面向 Windows 平台。

## 快速开始

1. 安装 Rust

```powershell
rustup default stable
```

2. 在项目根目录构建

```powershell
cargo build
```

3. 运行

```powershell
cargo run
```

## 配置与数据

- 配置文件：%APPDATA%/WonderPin/config.json
- 默认布局根目录：%APPDATA%/WonderPin/layouts
- OCR 模型目录：data/ocr_models/
- 本地化资源：data/locales/

应用会在首次启动时生成默认配置与目录结构。

## 热键与设置

- 热键、鼠标组合键、布局策略、主题等均可在设置窗口中调整。
- 默认包含全局热键与内部热键两套机制。
- 常见动作（粘贴、截图、分组、隐藏、撤销重做）都可配置。

## 当前状态说明

项目已具备完整主干能力，但仍有部分体验项处于持续完善中（以 docs/NEEDS.md 为准），例如：

- OCR/条码识别链路的交互细节与稳定性回归
- 某些复杂拖拽与框选边界场景
- 个别多媒体和编辑细节体验打磨

## 开发建议

- 修改交互逻辑前，优先阅读：
  - src/main.rs
  - src/sticker/sticker_core.rs
  - src/sticker/sticker_view.rs
  - src/capture/capture_session.rs
- 新增交互动作时，建议同步设计 undo/redo 行为。
- 涉及布局目录切换时，注意 watcher、active root、autosave 的联动。

## 许可证

仓库当前未明确发布 LICENSE 文件；如需对外分发，请先补充许可证声明。
