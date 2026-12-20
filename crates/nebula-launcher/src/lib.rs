// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under the MIT License: use, modify and distribute freely,
// provided that the copyright and permission notice are retained.
// Full text: the LICENSE file at the repository root.
// SPDX-License-Identifier: MIT
//! `nebula-launcher` 应用库：便携启动器、内嵌运行库释放、启动默认文件加载与面板自动化宿主。

// 宿主生命周期：create → run → run_start_dir → stop；启动库由 <启动器目录>/start/ 显式编排。
pub mod host;
// 编译库：应用目录 → 独立可执行文件（字节码 / 解释器两种模式）。
pub mod compile;
// 启动默认文件。
pub mod defaults;
// 内嵌 pkg / start 的读取与释放。
pub mod bundle;
// 启动器设置。
pub mod settings;
// 库管理器：清单、安装 / 删除 / 同步、签名与 `np` CLI。
pub mod pkg;
// 语言工具链子命令（fmt / lint / doc / test / lsp / dap / repl / ext-sign）。
// 放在 lib 层是因为两个入口共用同一份实现：`nebula-launcher`（发布态唯一入口）
// 与 `nebula-cli`（开发期便捷壳）。只做参数分发，能力全部来自 `nebula` 引擎。
pub mod cli;

// 公开入口：宿主生命周期。
pub use host::{create, run, run_start, run_start_dir, run_start_shared, serving, stop};

// 公开入口：启动默认文件。
pub use defaults::{load_defaults, load_defaults_from};
