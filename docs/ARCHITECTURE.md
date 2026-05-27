# WonderPin 架构设计文档

## 1. 项目定位

WonderPin 是一个以 Windows 桌面为主战场的视觉工作台，目标是融合以下能力：

- 贴图与参考板管理（接近 Snipaste / PureRef 的工作方式）
- 截图、标注、识别（OCR / 条码）
- 多 Layout 文件夹组织和本地持久化
- 与 Wanderer 项目通过命名管道联动

当前实现以高交互流畅度为核心，采用“数据管理器 + 视图管理器 + 事件循环”的架构。

---

## 2. 总体架构

### 2.1 分层视角

- 应用编排层：`src/main.rs`
- 领域数据层：`src/sticker/sticker_core.rs`
- 视图渲染层：`src/sticker/sticker_view.rs`、`src/sticker/compositor.rs`
- 分组容器层：`src/sticker/sticker_group/*`
- 截图引擎层：`src/capture/*`
- 标注工具层：`src/drawing/*`
- UI 组件层：`src/components/*`、`src/ui/*`
- 平台与集成层：`src/utils/*`
- 配置与持久化层：`src/config.rs` + `*.layoutdata`

### 2.2 核心运行模型

- 单主线程高频轮询主循环（目标约 144 FPS）
- 主循环已拆分为 6 个子泵（按职责分段调度）：
  - `pump_input`：焦点追踪、内部/全局热键
  - `pump_fs`：文件系统事件过滤、批处理与创建事件防抖
  - `pump_integration`：Wanderer 桥接消息、屏角触发
  - `pump_capture`：截图引擎驱动与结果导入
  - `pump_ui`：视图事件、编辑态、组/目录树/托盘/设置
  - `pump_persistence`：undo 提交、防抖自动保存、调试快照
- 通过 `MainLoopState` 统一承载循环态（autosave、FS pending、scroll undo、设置窗状态）
- 正在引入统一动作总线（`AppAction` + `reduce_action` + `AppEffect`）：
  - 已接入入口：热键、托盘、屏角
  - 已统一动作：粘贴、截图触发、显隐/布局切换、显示未发布、创建板、分组编辑、撤销重做、层级与变换、保存、清空、退出请求
  - 当前保留直达分支：仅调试类热键（如调试视图/调试窗口切换）
- 少量后台线程处理外部 I/O：
  - 文件系统监听
  - Wanderer 命名管道收发
  - FFmpeg 预热
- 线程间以 channel 或内部队列传递事件

这种模型优点是状态一致性高，避免复杂锁竞争，并通过“泵式调度”降低了单个函数复杂度；代价是主循环模块仍需控制好每帧工作量。

---

## 3. 启动序列

应用启动（`main`）的关键步骤如下：

1. 加载 `AppConfig`，初始化语言、主题、默认快捷键、鼠标组合键。
2. 构建 `StickerManager`，注册布局根目录和热键绑定。
3. 决定启动 Layout 目录并尝试加载 `.default.layoutdata`。
4. 初始化全局/内部热键管理器。
5. 初始化托盘图标与命令队列。
6. 初始化贴图视图：
   - 尝试启动 DirectComposition 合成器
   - 创建贴图窗口
   - 首帧强制呈现
7. 初始化 `GroupViewManager` 并恢复已打开组。
8. 初始化 `CaptureSession`、文件监听器、屏幕角触发器、WandererBridge、FolderTreeUI。
9. 进入主循环。

---

## 4. 主循环与事件流

主循环每帧按“6 子泵 + 合成提交 + 帧率节流”执行：

1. `pump_input`
  - 处理设置窗口关闭后的热键重注册
  - 焦点追踪
  - 轮询内部热键与全局热键并分发动作
2. `pump_fs`
  - 拉取 FS 事件并过滤（跳过 `.trash` 与非贴图扩展）
  - 非创建事件即时处理
  - 创建事件约 500ms 防抖批量处理（含自动排列与选中）
3. `pump_integration`
  - 处理 Wanderer 入站消息（含 metadata 绑定）
  - 处理屏幕角动作
4. `pump_capture`
  - 驱动 capture overlay
  - 消费 `CaptureResult` 并导入贴图/文本
5. `pump_ui`
  - 消费贴图视图事件（ViewEvent）
  - 处理 editable_text 会话
  - group/folder tree/settings/tray 事件
  - 托盘命令优先映射为 `AppAction`，由 reducer 统一执行业务语义
  - 托盘退出信号
6. `pump_persistence`
  - scroll undo 自动提交（约 400ms）
  - debug undo snapshot 推送
  - autosave 防抖（约 3s）
7. DirectComposition `commit_if_dirty`
8. 帧率节流（目标约 144 FPS）

当前调度入口位于 `src/main.rs` 的主循环，6 个子泵分别在同文件中定义，便于后续继续下沉到独立模块。

---

## 5. 核心模块职责

## 5.1 配置层

- `src/config.rs`
  - 定义 `AppConfig`、`CaptureConfig`、`StickerDefaults`、`WandererConfig`
  - 默认配置路径：`%APPDATA%/WonderPin/config.json`
  - 默认布局根路径：`%APPDATA%/WonderPin/layouts`
  - 管理默认热键和指针组合键迁移

## 5.2 贴图领域层

- `src/sticker/sticker_core.rs`
  - 核心实体：`Sticker`、`CanvasBoard`、`StickerId`、`GroupId`
  - 核心服务：`StickerManager`
  - 负责：
    - 贴图导入/删除/更新
    - 选中、多选、显隐、分组
    - 布局排列策略参数
    - undo/redo 栈与批处理
    - 布局读写与文件事件处理

## 5.3 贴图视图与渲染层

- `src/sticker/sticker_view.rs`
  - `StickerViewManager` 负责窗口生命周期和交互事件（拖拽、缩放、旋转、裁剪等）
  - 与 `StickerManager` 做增量同步（dirty id / full sync）
- `src/sticker/compositor.rs`
  - DirectComposition / D3D11 合成，失败时可回退路径

## 5.4 分组层

- `src/sticker/sticker_group/*`
  - `GroupViewManager` 维护组打开状态、组头交互和嵌套贴图视图行为
  - 组以 `CanvasBoard` 建模，支持固定/自适应尺寸模式

## 5.5 截图与识别层

- `src/capture/capture_session.rs`
  - 管理 overlay、截图框、工具栏、结果输出
  - 输出 `CaptureResult::Captured` 或 `CaptureResult::TextRecognized`
- `src/capture/ocr_engine.rs` / `ocr_windows.rs` / `ocr_paddle.rs`
  - 提供 Windows OCR 和 Paddle OCR 能力封装
- `src/capture/recognition.rs`
  - 提供二维码/条码识别入口

## 5.6 标注层

- `src/drawing/tool.rs`
  - 定义可扩展的 `DrawingTool` trait
  - 抽象对象样式、子工具栏、输入事件
- `src/drawing/annotation.rs`
  - 管理标注对象集合和标注级 undo/redo
- `src/drawing/tools/*`
  - 各具体工具（图形、画笔、文字、效果）

## 5.7 UI 与组件层

- `src/ui/tray.rs`：系统托盘和命令队列
- `src/ui/settings_window.rs`：设置窗口（egui）
- `src/components/context_menu.rs`：右键菜单行为
- `src/components/folder_tree.rs`：布局目录树与切换动作
- `src/components/editable_text.rs`：文字贴图编辑

## 5.8 平台与集成层

- `src/utils/windows_platform.rs`
  - 全局热键注册、内部热键轮询、剪贴板读取、焦点判定
- `src/utils/fs_watcher.rs`
  - 文件系统监听（Windows 使用 ReadDirectoryChangesW 路径）
- `src/utils/wanderer_api.rs`
  - 与 Wanderer 的命名管道协议和消息线程
- `src/utils/localize.rs`
  - 本地化文本加载

---

## 6. 关键数据流

### 6.1 粘贴/拖拽导入

输入源（剪贴板、外部拖拽、Wanderer 消息）
-> `ClipboardPayload`
-> `StickerManager::import_clipboard*`
-> 生成贴图与组关系
-> `StickerViewManager` 创建/同步窗口
-> 布局与自动缩放后呈现
-> 标记 autosave

### 6.2 截图到贴图

用户触发截图
-> `CaptureSession` 产出图像缓冲或识别文本
-> 主循环消费 `CaptureResult`
-> 转为 Buffer/Text 贴图导入
-> 依据截图矩形调整位置/缩放

### 6.3 文件夹增量同步

文件监听事件
-> 按类型分批
-> `StickerManager::handle_fs_events_batch`
-> 创建/删除/刷新贴图
-> 视图同步

### 6.4 撤销重做

交互期间按操作类型打开 undo group
-> 连续滚轮等行为延迟提交
-> `undo`/`redo` 回滚数据层状态
-> 视图层增量同步

---

## 7. 持久化模型

- 全局配置：`%APPDATA%/WonderPin/config.json`
- 布局数据：每个 Layout 目录中的 `.default.layoutdata`
- 本地化：`data/locales/*.json`
- OCR 模型：`data/ocr_models/`

`.default.layoutdata` 保存内容包含：

- 贴图列表（位置、缩放、旋转、透明度、裁剪、滤镜、源路径等）
- 组列表（成员、标题、布局策略、显示状态等）
- 自增 ID 与全局显示状态

---

## 8. 技术栈映射

- Win32 接口：`windows`
- 桌面 UI（设置窗）：`egui` / `eframe`
- 图像处理：`image`、`gif`、`psd`
- 视频：`ffmpeg-sidecar`
- OCR：`ort`（Paddle）+ Windows OCR API
- 条码：`rxing`
- 持久化：`serde` / `serde_json`
- 数据库能力预留：`rusqlite`

---

## 9. 当前架构风险与待优化点

结合 `docs/NEEDS.md` 与代码现状，建议在架构文档层面明确如下“进行中事项”：

- OCR/二维码功能已有入口与结果通道，但交互完整性仍需回归验证。
- 复杂交互（框选、组内拖拽边界条件）仍有若干行为一致性问题。
- 文件监听与自动保存存在相互影响风险，已通过扩展名过滤和防抖降低，但仍建议增加诊断日志。
- 主循环职责较重，后续可考虑把非实时任务进一步异步化。

---

## 10. 维护建议

- 保持“数据层与视图层分离”原则，所有状态变更优先走 `StickerManager`。
- 新增交互动作时，优先定义 undo 语义，再落地具体行为。
- 所有新功能入口应接入统一热键/托盘/菜单体系，避免重复分发逻辑。
- 涉及布局切换和文件移动的逻辑，务必同步更新 watcher 与 active root。
