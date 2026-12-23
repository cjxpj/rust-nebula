//! `dap` 子命令：调试适配器只支持标准输入输出。

use super::print_help;

pub(super) fn cmd_dap(args: &[String]) -> Result<i32, String> {
    let mut stdio = false;
    for arg in args {
        match arg.as_str() {
            "--stdio" => stdio = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            other => return Err(format!("dap 只支持 --stdio，未知参数：{other}")),
        }
    }
    if !stdio {
        return Err("用法：nebula dap --stdio".to_string());
    }
    nebula::init();
    nebula::toolkit::dap::run_stdio().map(|_| 0)
}
