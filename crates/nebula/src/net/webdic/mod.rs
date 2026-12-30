//! Web 词库：HTML/脚本渲染、模板与 Web 请求处理。

use std::cell::RefCell;

use std::collections::HashMap;

use std::path::{Path, PathBuf};

use std::sync::atomic::AtomicI64;

use std::sync::{Arc, Mutex};

use indexmap::IndexMap;

use regex::Regex;

use crate::base::error::Result;

use crate::net::http::types::{HttpRequest, HttpResponse};

use crate::runtime::core::inputs::DicInputs;

use crate::runtime::exec::interp::dic_run_line_boundary;

use crate::runtime::core::model::{BuildValue, ExecCtx, NasFunc, SingleValue, SysState};

use crate::runtime::dict::runner::{dic_run, NebulaDic};

use crate::runtime::core::value::convert::{any_to_string, is_json, json_to_value, value_to_json};
use crate::base::util::base64_encode;

use crate::runtime::core::value::{DicVal, Val, Value};

thread_local! {
    static WEB_CTX: RefCell<Option<Arc<WebCtx>>> = const { RefCell::new(None) };
}

mod serve;
mod api;
mod script;
mod template;
mod ctx;
mod request;
pub use serve::serve_with_router;
pub use serve::serve_with_route_func;
pub use serve::dic_run_file;
pub use serve::run_web_file;
pub use serve::render_local;
pub use serve::render_local_text;
pub use serve::WebOutput;
pub use serve::CloudOutput;
pub use serve::serve_content;
pub use serve::serve_web_dic;
#[allow(unused_imports)]
use serve::dispatch_result;
#[allow(unused_imports)]
use serve::public_root;
#[allow(unused_imports)]
use serve::join_path;
#[allow(unused_imports)]
use serve::ext_lower;
#[allow(unused_imports)]
use api::render_api_file;
#[allow(unused_imports)]
use api::render_md_file;
#[allow(unused_imports)]
use api::render_web_file;
#[allow(unused_imports)]
use script::run_web_dic;
pub(crate) use script::inline_blocks;
#[allow(unused_imports)]
use script::replace_inline_blocks;
#[allow(unused_imports)]
use script::InlineBlock;
#[allow(unused_imports)]
use script::run_block;
#[allow(unused_imports)]
use script::block_dic;
#[allow(unused_imports)]
use script::normalize_newlines;
#[allow(unused_imports)]
use script::prepare_block;
#[allow(unused_imports)]
use script::trim_web_script_indent;
#[allow(unused_imports)]
use script::leading_ws_chars;
#[allow(unused_imports)]
use script::dedent_by;
#[allow(unused_imports)]
use script::ScriptBlock;
#[allow(unused_imports)]
use script::extract_nebula_scripts;
#[allow(unused_imports)]
use script::VOID_ELEMENTS;
#[allow(unused_imports)]
use script::tag_name_of;
#[allow(unused_imports)]
use script::split_raw_text;
#[allow(unused_imports)]
use script::find_ci;
#[allow(unused_imports)]
use script::attr_value;
#[allow(unused_imports)]
use template::EscCtx;
#[allow(unused_imports)]
use template::URL_ATTRS;
#[allow(unused_imports)]
use template::FILTER_FAILSAFE;
#[allow(unused_imports)]
use template::render_template;
#[allow(unused_imports)]
use template::escape_value;
#[allow(unused_imports)]
use template::js_value;
#[allow(unused_imports)]
use template::is_safe_url;
#[allow(unused_imports)]
use template::js_str_escape;
#[allow(unused_imports)]
use template::css_escape;
#[allow(unused_imports)]
use template::TmplState;
#[allow(unused_imports)]
use template::starts_ci;
#[allow(unused_imports)]
use template::attr_escape;
#[allow(unused_imports)]
use template::html_escape;
#[allow(unused_imports)]
use ctx::current_web_ctx;
#[allow(unused_imports)]
use ctx::with_web_ctx;
#[allow(unused_imports)]
use ctx::WebCtx;
#[allow(unused_imports)]
use ctx::pick_content_type;
#[allow(unused_imports)]
use ctx::UploadData;
#[allow(unused_imports)]
use ctx::UploadFiles;
#[allow(unused_imports)]
use ctx::make_web_funcs;
#[allow(unused_imports)]
use request::post_value;
#[allow(unused_imports)]
use request::query_all_json;
#[allow(unused_imports)]
use request::post_all_json;
#[allow(unused_imports)]
use request::PostData;
#[allow(unused_imports)]
use request::parse_request_post;
#[allow(unused_imports)]
use request::streamed_post;
#[allow(unused_imports)]
use request::fields_to_value;
#[allow(unused_imports)]
use request::header_lookup;
#[allow(unused_imports)]
use request::multipart_boundary;
#[allow(unused_imports)]
use request::parse_multipart;
#[allow(unused_imports)]
use request::strip_crlf_prefix;
#[allow(unused_imports)]
use request::strip_crlf_suffix;
#[allow(unused_imports)]
use request::find_subslice;
#[allow(unused_imports)]
use request::part_attr;
#[allow(unused_imports)]
use request::parse_form;
#[allow(unused_imports)]
use request::urldecode;
#[cfg(test)]
mod tests;
