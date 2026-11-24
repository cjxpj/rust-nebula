// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under The Nebula License 1.0: use, modify and distribute freely,
// provided that notices are retained and modified versions are not named "Nebula".
// Full text: the LICENSE file in this crate.
// SPDX-License-Identifier: LicenseRef-Nebula-1.0
//! `nebula-launcher` 应用库：便携启动器、内嵌运行库释放、启动默认文件加载与面板自动化宿主。

// 宿主生命周期：create → run → run_start_dir → stop；启动库由 <启动器目录>/start/ 显式编排。
pub mod host;
// 启动默认文件。
pub mod defaults;
// 内嵌 pkg / start 的读取与释放。
pub mod bundle;
// 启动器设置。
pub mod settings;
// 库管理器：清单、安装 / 删除 / 同步、签名与 `np` CLI。
pub mod pkg;

// 公开入口：宿主生命周期。
pub use host::{create, run, run_start, run_start_dir, serving, stop};

// 公开入口：启动默认文件。
pub use defaults::{load_defaults, load_defaults_from};
