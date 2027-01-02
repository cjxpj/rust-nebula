//! 语法行词法、块结构、缩进规范化与语法扩展处理。

use crate::base::util::scan_key_prefix_dyn;

mod blocks;
mod assign;
mod line;
mod call;
mod indent;
mod expand;
mod struct_block;
mod normalize;
mod tracker;
mod type_block;
pub(crate) use type_block::parse_typed_struct_block;
pub(crate) use type_block::return_type_block_head;
pub(crate) use type_block::typed_struct_block_head;
pub(crate) use blocks::MATCH_OPEN;
pub(crate) use blocks::MATCH_CLOSE;
pub(crate) use blocks::MATCH_CASE_HEAD;
#[allow(unused_imports)]
use blocks::MATCH_ASSIGN_OPEN;
pub(crate) use blocks::match_assign_rest;
pub(crate) use blocks::LOOP_OPEN;
pub(crate) use blocks::LOOP_CLOSE;
pub(crate) use blocks::FOREVER_OPEN;
pub(crate) use blocks::EACH_OPEN;
pub(crate) use blocks::EACH_CLOSE;
pub(crate) use blocks::FUNC_OPEN;
pub(crate) use blocks::FUNC_CLOSE;
pub(crate) use blocks::TRY_OPEN;
pub(crate) use blocks::TRY_CLOSE;
pub(crate) use blocks::TX_OPEN;
pub(crate) use blocks::TX_CLOSE;
pub(crate) use blocks::TX_COMMIT_CLOSE;
pub(crate) use blocks::TX_ROLLBACK_OPEN;
pub(crate) use blocks::TX_ROLLBACK_CLOSE;
pub(crate) use blocks::FINALLY_CLOSE;
pub use blocks::BlockKind;
pub use blocks::TextBlockModifiers;
pub use blocks::text_block_modifiers;
pub use blocks::block_open;
pub use blocks::block_close;
#[allow(unused_imports)]
use blocks::is_tx_header;
pub(crate) use blocks::tx_rollback_var;
pub use assign::AssignOp;
pub use assign::Decl;
pub use assign::Assign;
#[allow(unused_imports)]
use assign::split_decl;
pub use assign::member_typed_assign;
pub use assign::json_member_write_path;
pub use assign::json_member_append_path;
pub use assign::lex_assign;
pub use assign::split_if_init;
pub use assign::lex_dot_assign;
pub use assign::lex_func_list_decl;
#[allow(unused_imports)]
use assign::parse_new_assign_value;
pub use assign::is_new_ctor_open;
pub use assign::new_ctor_open;
#[allow(unused_imports)]
use assign::split_typed_decl;
pub use line::LineForm;
pub use line::EntryHead;
pub use line::lex_line;
pub use line::parse_entry_head;
pub use line::is_entry_definition_line;
pub use line::entry_names;
pub use line::is_any_entry_head_line;
pub use line::recognizes_head;
pub use line::parse_import_line;
pub use line::valid_import_alias;
pub use call::parse_raw_literal;
pub use call::parse_raw_literal_at;
pub use call::is_call_line;
pub use call::parse_trigger_prefix;
#[allow(unused_imports)]
use call::find_return_annotation;
pub use call::split_return_annotation;
pub use call::split_type_params;
pub(crate) use call::split_param_suffix;
#[allow(unused_imports)]
use indent::indent_width;
#[allow(unused_imports)]
use indent::leading_ws;
#[allow(unused_imports)]
use indent::common_ws_len;
#[allow(unused_imports)]
use indent::text_block_dedent_len;
#[allow(unused_imports)]
use indent::dedent_text_line;
pub use indent::IndentIssue;
pub(crate) use indent::indent_try_key;
pub(crate) use indent::python_if_header;
pub(crate) use indent::is_bare_if;
pub(crate) use indent::python_elif_header;
pub(crate) use indent::python_else_header;
pub(crate) use indent::python_block_header;
#[allow(unused_imports)]
use indent::strip_loop_decl;
pub(crate) use indent::indent_loop_header;
pub use indent::async_func_header;
pub use indent::discard_async_func_header;
pub(crate) use indent::indent_async_assign;
#[allow(unused_imports)]
use indent::is_bare_name;
pub use indent::FuncBoxHeader;
pub use indent::parse_func_box_header;
pub(crate) use indent::indent_func_header;
#[allow(unused_imports)]
use indent::close_indent_frames;
#[allow(unused_imports)]
use indent::LeafCopy;
#[allow(unused_imports)]
use indent::leaf_open;
#[allow(unused_imports)]
use expand::EndKind;
#[allow(unused_imports)]
use expand::end_block_header;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use expand::end_block_is_if;
#[allow(unused_imports)]
use expand::match_open_text;
#[allow(unused_imports)]
use expand::is_match_branch_head;
#[allow(unused_imports)]
use expand::is_close_line;
pub(crate) use expand::is_match_block_header;
#[allow(unused_imports)]
use expand::end_is_if_branch;
pub(crate) use expand::is_close_keyword;
pub use expand::expand_end_blocks;
pub use expand::EndBlockExpansion;
#[allow(unused_imports)]
use expand::ExpandedLines;
pub use expand::expand_end_blocks_full;
pub use expand::has_block_syntax;
pub use struct_block::StructHead;
#[allow(unused_imports)]
use struct_block::plain_ident;
#[allow(unused_imports)]
use struct_block::plain_ident_path;
#[allow(unused_imports)]
use struct_block::var_ref;
pub use struct_block::struct_block_header;
#[allow(unused_imports)]
use struct_block::inc_struct_target;
#[allow(unused_imports)]
use struct_block::inc_array_member_target;
#[allow(unused_imports)]
use struct_block::member_block_head;
#[allow(unused_imports)]
use struct_block::return_prefix;
pub use struct_block::StructBlockKind;
pub use struct_block::inline_json_shape_header;
pub use struct_block::struct_block_open;
#[allow(unused_imports)]
use struct_block::StructClose;
#[allow(unused_imports)]
use struct_block::ArrayClose;
#[allow(unused_imports)]
use struct_block::is_json_entry_head;
#[allow(unused_imports)]
use struct_block::child_path;
pub use normalize::normalize_indent_if;
pub(crate) use normalize::normalize_expanded_if;
#[allow(unused_imports)]
use normalize::normalize_indent_if_core;
pub use normalize::next_nonblank_line;
#[allow(unused_imports)]
use normalize::body_is_explicit;
pub use normalize::is_head_line;
pub use normalize::is_object_create_assign;
pub use normalize::first_head_like_line;
pub use normalize::first_blank_outside_block;
#[allow(unused_imports)]
use tracker::BlockFrame;
#[allow(unused_imports)]
use tracker::IndentFrameKind;
#[allow(unused_imports)]
use tracker::IndentFrame;
#[allow(unused_imports)]
use tracker::is_indent_branch;
#[allow(unused_imports)]
use tracker::indent_frame_kind;
pub use tracker::next_code_line;
pub use tracker::BlockTracker;
#[allow(unused_imports)]
use tracker::closes;
#[cfg(test)]
mod tests;

pub use assign::val_text_test;
