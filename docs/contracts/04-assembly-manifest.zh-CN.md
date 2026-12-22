# 契约四：装配说明书

[契约导航](README.zh-CN.md) · [开发参考](../development/README.zh-CN.md)

交给内核的实例与显式接线描述，是纯数据文档（JSON）。它描述有效装配，不等于某份磁盘配置文件包含全部运行状态。可版本管理、可 diff、可由程序生成与修改——"一份数据、多支笔"：开发者用宿主语言的类型化 API 生成，产品界面或 agent 也可通过受控路径生成。机器可读正本在 `schemas/assembly_manifest.json`；Rust 化身在 `crates/lattice-core/src/contracts/assembly.rs`（`AssemblyManifest`），二者由 `tests/schema_canon.rs` 双向钉住（标准装配整卷实测过正本）。

## 结构

```json
{
  "instances": {
    "界面":       { "component": "terminal-ui" },
    "主循环":     { "component": "main-loop" },
    "模型适配":   { "component": "anthropic-adapter", "config": { "model": "..." } },
    "工具执行器": { "component": "tool-runner" }
  },
  "wires": [
    { "from": "界面.用户输入",      "to": "主循环.输入口" },
    { "from": "主循环.模型请求",    "to": "模型适配.请求口" },
    { "from": "模型适配.模型结果",  "to": "主循环.回复口" },
    { "from": "主循环.工具请求",    "to": "工具执行器.执行口" },
    { "from": "工具执行器.执行结果", "to": "主循环.结果口" },
    { "from": "主循环.对外输出",    "to": "界面.显示口" }
  ]
}
```

- `instances`：实例名 → 用哪个部件、带什么私有配置（`config` 核心不解读，原样交给部件）。
- `wires`：全部接线，端点写法 `"实例名.口名"`。一个输出口可以接多根线；工具请求另按提供者声明定向投递，关卡与观察者仍按接线接收，见[部件自述](03-component-manifest.zh-CN.md#当前随货工具的收集与暴露策略)。

## 产品配置与核心契约的分界

上述结构是送进内核的最终纯数据，不含文件合并或模型偏好的规则。标准聊天产品的 `LATTICE_ASSEMBLY` 文件在它外面再包一层：额外部件自述、完整 `assembly` 和显式 `runtimeSlots`。装配员先填写模型等运行时位置，再合并独立安装增补，最后把普通 `AssemblyManifest` 交给内核。完整基线读坏拒启；安装增补仍只增不覆盖。入口、格式和当前聊天宿主的角色限制见[产品装配配置](../development/assembly-configuration.zh-CN.md)与 [product_assembly.json](../../schemas/product_assembly.json)，不扩充本契约的名词与字段。

## 体检（开跑前强制，任何一条问题都阻止启动）

由 `inspect_assembly` 执行，逐条指出问题出在哪根线、哪个部件：

1. 实例引用的部件必须存在于注册表；
2. 信纸类型注册无冲突（同一类型只有一个注册者，`core.*` 保留给核心）；
3. 口上引用的事件类型必须已注册；输出口不得声明 `"*"`；
4. 每根线：端点格式合法、实例与口真实存在、方向正确（from 是输出口，to 是输入口）；
5. 类型兼容：输出口会发出的每种类型，输入口都必须接受（输入口为 `"*"` 除外）。

## 铁律

核心**从不发明接线**。投递依据当前有效装配中的显式接线；安装部件的“默认接线”是安装流程解析并加入的结果。检查产品基线、运行时填充和安装增补如何得到当前有效装配，才能判断实际接线，不能把打开某一份原始磁盘文件等同于看到了所有动态状态。
