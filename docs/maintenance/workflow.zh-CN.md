# 协作流程

[English](workflow.md) · [贡献规则](../../CLAUDE.md)

`main` 是唯一的长期分支。所有改动都从短期分支经合并请求进入 `main`，版本也从 `main` 发布。已有公开提交保持不动，包括原 `develop` 分支的历史；这套流程约束后续改动，不倒造之前不存在的分支历史。

## 分支与合并请求

| 分支 | 从哪里创建 | 合到哪里 | 用途 |
| --- | --- | --- | --- |
| `feature/<名称>` | `main` | `main` | 新功能 |
| `fix/<名称>` | `main` | `main` | 修复，包括紧急修复 |
| `docs/<名称>` | `main` | `main` | 只改文档 |
| `chore/<名称>` | `main` | `main` | 维护、测试、CI 和构建 |
| `release/next` | 由 **Prepare release** 创建 | `main` | 发布候选，合并即发布 |

名称用 `<issue>-<描述>`，例如 `fix/154-vt100-dimensions`。不得直接向 `main` 推送改动，不得强推或删除它。分支名只约束合并方向，不能证明代码从哪里来；审查时仍须检查差异与祖先关系。

两条路线只留给仓库自动化：同仓库、由 `dependabot[bot]` 创建的 PR 可以使用 `dependabot/` 分支；只有同仓库的 `release/next` 分支能承载发布候选。检查和人工审阅不减免。详见[依赖与持续集成](supply-chain.zh-CN.md)。

普通改动的路径：

```sh
git fetch origin
git switch -c fix/123-short-description origin/main
# Edit and run focused tests.
git add <explicit-paths>
git commit
# Pushing requires maintainer authorization; fork contributors use their own remote.
git push -u origin fix/123-short-description
gh pr create --base main
```

提交标题和正文使用英文，标题遵循 Conventional Commits：`type: description` 或 `type(scope): description`，例如 `feat: add model switching`、`fix(cli): handle missing credentials`。类型取 feat、fix、perf、refactor、docs、test、style、chore、ci、build、revert 之一。不再要求自定义 `Type:` 尾注。按改动本身分类，不按分支名字分类；不兼容变更用 `!` 或 `BREAKING CHANGE:` 标记并说明迁移。详见[版本与变更记录](versioning.zh-CN.md)。

## 合并保留改动身份

只使用**保留原始提交的合并提交**，不使用压缩合并或变基合并。原始提交保留各自的身份；发布整理读取这些提交，排除合并提交。正式版本由 `Cargo.toml` 决定。

合并请求的标题、正文分别作为默认合并消息的标题、正文，因此：

- 合并请求标题和正文使用英文，标题采用 Conventional Commits 格式，按实际改动分类。
- 正文说明改动、验证证据和未验证部分，不需要自定义尾注。
- 合并时不要换回 GitHub 默认的不带规范前缀的标题。
- 必须等待必需检查通过，且分支已同步 `main`。本地同步产生的合并提交也遵守同一套标题规范，通常使用 `chore: ...`。

`workflow` 检查合并方向、合并请求提供的默认消息，以及本次进入目标分支的每条提交。它检查标题格式、拒绝中文标题；它不判断英文行文质量，也不代替人判断某项改动应归 feat 还是 fix。检查对象是合并请求真实的源分支，不是 GitHub 临时生成的试合并提交；推送后的检查也会核对实际合并消息。

## 分支保护

`main` 要求通过合并请求进入、审查讨论已解决、分支已同步 `main`，并且必需检查（`workflow`、`check`、`frontend`、`msrv`、`security`）通过。管理员同样受约束，禁止强推和删除。当前只有一位维护者，不强制第二人的批准；**这不是独立审查**，合并前维护者仍须检查差异与验证证据。检查失败时查原因，不绕过保护。

macOS 检查 `platform` 平时也是必需检查。2026-12-24 起暂时不是，因为 GitHub 缺 macOS 机器，很多任务还没开始就被取消。这是临时安排，机器恢复后改回必需。在那之前，它照样在每个合并请求和 `main` 上运行：

- `platform` 跑了并且失败，就是真失败，修好再合并。
- `platform` 没排到机器，不挡普通合并请求。
- 合并之后，`main` 仍须六项全部通过。
- 发布 PR 合并前，六项必须全部通过。GitHub 不会替 `platform` 拦这一条，要自己核对。

任务等机器约 15 分钟后会被取消，整次运行算失败。[重跑工作流](../../.github/workflows/rerun.yml)会为 **CI** 和 **Release** 重新申请，最多 12 次。只有失败全是因为没排到机器、并且这次运行仍是最新的，它才动手；真失败、被新推送顶掉的运行、过时的提交，它都不碰。

保护规则和合并方式是 GitHub 上的设置，不随克隆复制。派生仓库或新建仓库要单独配置；有 CI 文件和这篇文档，并不代表保护已经生效。

## 发布

什么时候发布由维护者决定，把发布 PR 合入 `main` 才确认本次发布；准备候选不等于发布。版本以 `Cargo.toml` 为正本，重要变更记录在 [CHANGELOG.md](../../CHANGELOG.md)。检查通过本身不构成发布授权。

1. 最低 Rust 版本落后时，先用普通 PR 抬上去（见[版本与变更记录](versioning.zh-CN.md)）。
2. 在 `main` 上运行 **Prepare release**。它按上次发布以来的提交算出下一个版本，创建或更新 `release/next` 的 PR，改版本号和变更记录。
3. 合并前 `main` 又有新提交时，再运行一次 **Prepare release** 刷新候选。
4. 六项检查全部通过（包括 `platform`）且发布范围得到确认后，合并发布 PR。**Release** 工作流对这个合并提交构建、签名、打标签并发布。

紧急修复走同一条路：`fix/` PR 合进 `main`，再发布。没有第二条线需要同步。详见[候选准备](release-preparation.zh-CN.md)和[发布与恢复](release-publication.zh-CN.md)。

不得为补流程的形式而改写已经公开的历史。
