//! 内置函数注册表：引擎全部内置函数在此集中注册，按区域注释分段；具体实现位于各领域模块。

use super::{reg, reg_void};
use crate::runtime::registry::{with_scope, BuiltinCategory, Scope};

/// 注册全部内置函数。引擎启动时调用一次。
pub fn register_all() {
    // ========================================================================
    // 核心（Core）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Core), || {
        // ---- 变量 ----
        reg("全局变量", super::var::global_var, "名称=文本 值=任意? => 任意");
        reg("存在变量", super::var::variable_exists, "名=文本 值=任意? => 布尔");
        reg("变量文本", super::var::variable_text, "名=文本 => 布尔");
        reg("临时写", super::var::temp_write, "键=文本 值=任意 秒=任意? => 文本");
        reg("临时读", super::var::temp_read, "键=文本 默认值=任意? => 任意");
        // ---- 流程 ----
        reg("判断", super::flow::eval_cond, "条件=文本 ...其余");
        reg("判断空值", super::flow::is_null_text, "值=文本 => 布尔");
        reg("判断值", super::flow::has_text_value, "值=文本 => 布尔");
        reg("是空", super::flow::is_empty_value, "值=任意 => 布尔");
        reg("是空文本", super::flow::is_empty_text, "值=文本 => 布尔");
        reg("匹配整数", super::flow::match_int, "文本=文本 => 布尔");
        reg("匹配数字", super::flow::match_number, "文本=文本 => 布尔");
        reg("STOP", super::flow::STOP, None);
        reg("报错", super::flow::report_error, "信息=任意 ...其余");
        reg("抛出", super::flow::throw_error, "类型=文本 信息=文本? 详情=任意?");
        reg("错误链", super::flow::error_chain, "错误=任意 => 文本");
        reg("成功", super::flow::make_success, "值=文本? ...其余 => 结果");
        reg("失败", super::flow::make_failure, "错误=任意 信息=文本? 详情=任意? ...其余 => 结果");
        reg("跳行", super::flow::skip_line, "触发词=文本");
        reg("回调", super::flow::invoke_callback, "函数=任意 ...其余");
        reg("重定向触发词", super::flow::redirect_trigger, "触发词=文本 => 文本");
        reg("继续执行", super::flow::continue_exec, None);
        // ---- 流式 ----
        reg("流式映射", super::stream::stream_map, "数组=JSON 回调=任意 上限=数值 => JSON");
        reg("流式过滤", super::stream::stream_filter, "数组=JSON 回调=任意 上限=数值 => JSON");
        reg("流式取前N", super::stream::stream_take, "数组=JSON N=数值 回调=任意? => JSON");
        reg("流式归约", super::stream::stream_reduce, "数组=JSON 初值=任意 回调=任意 上限=数值 => JSON");
        // ---- 集合 ----
        reg("最大N个", super::collections::max_n, "数组=任意 N=任意 => JSON");
        reg("最小N个", super::collections::min_n, "数组=任意 N=任意 => JSON");
        reg("二分查找", super::collections::binary_search_value, "数组=任意 目标值=任意 => 数值");
        reg("有序插入", super::collections::sorted_insert, "数组=任意 值=任意 => JSON");
        reg("队列创建", super::collections::queue_new, "=> JSON");
        reg("入队", super::collections::queue_push, "队列=任意 值=任意 => JSON");
        reg("出队", super::collections::queue_pop, "队列=任意 => JSON");
        reg("堆创建", super::collections::heap_new, "=> JSON");
        reg("堆压入", super::collections::heap_push, "堆=任意 值=任意 => JSON");
        reg("堆弹出", super::collections::heap_pop, "堆=任意 => JSON");
        super::misc::setup();
        // ---- 杂项 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("外部词库", super::misc::external_dic, "词库=文本 => JSON");
        reg("工作目录", super::misc::work_dir, "=> 文本");
        reg("程序目录", super::misc::program_dir, "=> 文本");
        reg("程序文件", super::misc::program_file, "=> 文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("添加定时任务", super::misc::add_scheduled_task, "间隔=文本 触发词=文本? 词库路径=文本? 一次性=布尔? 启动触发=布尔? 异步执行=布尔? => 文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("删除定时任务", super::misc::delete_scheduled_task, "编号=文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("定时任务列表", super::misc::scheduled_task_list, "=> JSON");
        // ---- 同步 ----
        reg("创建锁", super::sync::create_lock, "=> 对象");
        reg("创建原子", super::sync::create_atomic, "初值=数值? => 对象");
        reg("创建限流器", super::sync::create_limiter, "速率=数值 容量=数值? => 对象");
        // ---- 上下文（Go 风格 ctx） ----
        reg("创建上下文", super::context::create_context, "=> 对象");
        reg("当前上下文", super::context::current_context, "=> 对象");
        reg(
            "在上下文中执行",
            super::context::run_in_context,
            "上下文=任意 函数=文本 ...参数 => 任意",
        );
        // ---- 扩展 ----
        #[cfg(all(feature = "pinyin", not(target_arch = "wasm32")))]
        reg("中文转拼音", super::extra::chinese_to_pinyin, "中文文本=文本 => JSON");
        reg("哈基米加密", super::extra::hajimi_encrypt, "文本=文本 密钥=文本? => 文本");
        reg("哈基米解密", super::extra::hajimi_decrypt, "文本=文本 密钥=文本? => 文本");
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Core).desktop(), || {
        // ---- 枚举 ----
        reg("枚举", super::enums::construct, "枚举名=文本 变体=文本 载荷=任意 ...其余 => JSON");
    });

    // ========================================================================
    // 文本（Text）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Text), || {
        // ---- 字符串 ----
        reg("文本长度", super::string::text_len, "文本=文本 => 数值");
        reg("长度", super::string::length, "文本=文本 => 数值");
        reg("去除左右", super::string::trim_chars, "文本=文本 字符集=文本? => 文本");
        reg("去除左", super::string::trim_left_chars, "文本=文本 字符集=文本? => 文本");
        reg("去除右", super::string::trim_right_chars, "文本=文本 字符集=文本? => 文本");
        reg("字符拼接", super::string::join_chars, "分隔符=文本 文本数组=文本 => 文本");
        reg("查找字", super::string::find_text, "文本=文本 子文本=文本 => 数值");
        reg("取中间", super::string::substring_between, "文本=文本 起点文本=文本 终点文本=文本? => 文本");
        reg("首末之间", super::string::between_marks, "文本=文本 起始标记=文本 结束标记=文本 => 文本");
        reg("截取", super::string::substring_range, "文本=文本 起始位置=数值 长度=数值? => 文本");
        reg("取前字符", super::string::take_prefix_chars, "个数=数值 文本=文本 => 文本");
        reg("取后字符", super::string::take_suffix_chars, "个数=数值 文本=文本 => 文本");
        reg("截取前", super::string::take_prefix_bytes, "文本=文本 字节数=数值 => 文本");
        reg("截取后", super::string::take_suffix_bytes, "文本=文本 字节数=数值 => 文本");
        reg("替换", super::string::replace_text, "文本=文本 旧文本=文本 新文本=文本 次数=文本? => 文本");
        reg("分割", super::string::split_text, "分隔符=文本 文本=文本 范围=数值? => JSON");
        reg("分割匹配", super::string::split_contains, "分隔符=文本 文本=文本 要匹配的段=文本 => 布尔");
        reg("字符切片", super::string::char_slice, "文本=文本 => JSON");
        reg("大写字母", super::string::to_upper, "文本=文本 => 文本");
        reg("小写字母", super::string::to_lower, "文本=文本 => 文本");
        reg("数字格式化", super::string::format_number, "数字=数值 小数位=数值 进制=文本? => 文本");
        reg("数字转中文", super::string::number_to_chinese, "数字=任意 => 文本");
        reg("数字转中文单位", super::string::number_to_chinese_unit, "数字=任意 => 文本");
        // ---- 正则 ----
        reg("正则", super::regexp::regex_capture, "正则表达式=文本 文本=文本 => JSON");
        reg("正则全部", super::regexp::regex_all, "正则表达式=文本 文本=文本 => JSON");
        reg("正则转义", super::regexp::regex_escape, "文本=文本 => 文本");
        reg("正则匹配", super::regexp::regex_is_match, "正则表达式=文本 文本=文本 => 布尔");
        reg("正则替换", super::regexp::regex_replace, "文本=文本 正则=文本 替换=文本 次数=数值? => 文本");
        reg("正则命名", super::regexp::regex_named, "正则表达式=文本 文本=文本 => JSON");
        // ---- 时区文本 ----
        reg("时区转换", super::tztext::zone_convert, "时间戳=任意 源时区=文本? 目标时区=文本? 格式=文本? => 文本");
        reg("当前时区", super::tztext::current_zone, "=> 文本");
        reg("时区列表", super::tztext::zone_list, "=> JSON");
        reg("文本差异", super::tztext::text_diff, "文本1=文本 文本2=文本 比对方式=文本? => JSON");
        reg("解析命令行", super::tztext::parse_cli, "命令行文本=文本 规格=文本? => JSON");
    });

    // ========================================================================
    // 数学（Math）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 数学 ----
        reg("计算", super::math::calc_value, "左值=任意 右值=任意? ...其余 => 数值");
        reg("四舍五入", super::math::round_value, "数字=数值 保留小数位=数值? 舍入模式=文本? => 数值");
        reg("设置数值精度", super::math::set_precision, "位数=数值 舍入模式=文本? => 文本");
        reg("数值精度", super::math::precision_info, "=> JSON");
        reg("绝对值", super::math::abs_value, "数值=数值 => 数值");
        reg("abs", super::math::abs, "数值=数值 => 数值");
        reg("平方根", super::math::sqrt_value, "数值=数值 => 数值");
        reg("sqrt", super::math::sqrt, "数值=数值 => 数值");
        reg("幂运算", super::math::pow_value, "底数=数值 指数=数值 => 数值");
        reg("pow", super::math::pow, "底数=数值 指数=数值 => 数值");
        reg("向上取整", super::math::ceil_value, "数值=数值 => 数值");
        reg("ceil", super::math::ceil, "数值=数值 => 数值");
        reg("向下取整", super::math::floor_value, "数值=数值 => 数值");
        reg("floor", super::math::floor, "数值=数值 => 数值");
        reg("正弦", super::math::sin_rad, "弧度=数值 => 数值");
        reg("sin", super::math::sin, "弧度=数值 => 数值");
        reg("余弦", super::math::cos_rad, "弧度=数值 => 数值");
        reg("cos", super::math::cos, "数值=数值 => 数值");
        reg("正切", super::math::tan_rad, "弧度=数值 => 数值");
        reg("tan", super::math::tan, "数值=数值 => 数值");
        reg("反正弦", super::math::asin_rad, "数值=数值 => 数值");
        reg("asin", super::math::asin, "数值=数值 => 数值");
        reg("反余弦", super::math::acos_rad, "数值=数值 => 数值");
        reg("acos", super::math::acos, "数值=数值 => 数值");
        reg("反正切", super::math::atan_rad, "数值=数值 => 数值");
        reg("atan", super::math::atan, "数值=数值 => 数值");
        reg("反正切2", super::math::atan2_value, "y=数值 x=数值 => 数值");
        reg("atan2", super::math::atan2, "纵坐标=数值 横坐标=数值 => 数值");
        reg("指数", super::math::exp_value, "数值=数值 => 数值");
        reg("exp", super::math::exp, "数值=数值 => 数值");
        reg("自然对数", super::math::ln_value, "数值=数值 => 数值");
        reg("log", super::math::log, "数值=数值 => 数值");
        reg("ln", super::math::ln, "数值=数值 => 数值");
        reg("常用对数", super::math::log10_value, "数值=数值 => 数值");
        reg("log10", super::math::log10, "数值=数值 => 数值");
        reg("二进制对数", super::math::log2_value, "数值=数值 => 数值");
        reg("log2", super::math::log2, "数值=数值 => 数值");
        reg("立方根", super::math::cbrt_value, "数值=数值 => 数值");
        reg("cbrt", super::math::cbrt, "数值=数值 => 数值");
        reg("角度转弧度", super::math::deg_to_rad, "角度=数值 => 数值");
        reg("deg2rad", super::math::deg2rad, "角度=数值 => 数值");
        reg("弧度转角度", super::math::rad_to_deg, "弧度=数值 => 数值");
        reg("rad2deg", super::math::rad2deg, "弧度=数值 => 数值");
        reg("百分度转弧度", super::math::gon_to_rad, "百分度=数值 => 数值");
        reg("gon2rad", super::math::gon2rad, "百分度=数值 => 数值");
        reg("弧度转百分度", super::math::rad_to_gon, "弧度=数值 => 数值");
        reg("rad2gon", super::math::rad2gon, "弧度=数值 => 数值");
        reg("密位转弧度", super::math::mil_to_rad, "密位=数值 => 数值");
        reg("mil2rad", super::math::mil2rad, "密位=数值 => 数值");
        reg("弧度转密位", super::math::rad_to_mil, "弧度=数值 => 数值");
        reg("rad2mil", super::math::rad2mil, "弧度=数值 => 数值");
        reg("正弦度", super::math::sin_deg, "角度=数值 => 数值");
        reg("SinDeg", super::math::SinDeg, "角度=数值 => 数值");
        reg("余弦度", super::math::cos_deg, "角度=数值 => 数值");
        reg("CosDeg", super::math::CosDeg, "角度=数值 => 数值");
        reg("正切度", super::math::tan_deg, "角度=数值 => 数值");
        reg("TanDeg", super::math::TanDeg, "角度=数值 => 数值");
        reg("正弦百分度", super::math::sin_gon, "百分度=数值 => 数值");
        reg("SinGon", super::math::SinGon, "百分度=数值 => 数值");
        reg("余弦百分度", super::math::cos_gon, "百分度=数值 => 数值");
        reg("CosGon", super::math::CosGon, "百分度=数值 => 数值");
        reg("正切百分度", super::math::tan_gon, "百分度=数值 => 数值");
        reg("TanGon", super::math::TanGon, "百分度=数值 => 数值");
        reg("正弦密位", super::math::sin_mil, "密位=数值 => 数值");
        reg("SinMil", super::math::SinMil, "密位=数值 => 数值");
        reg("余弦密位", super::math::cos_mil, "密位=数值 => 数值");
        reg("CosMil", super::math::CosMil, "密位=数值 => 数值");
        reg("正切密位", super::math::tan_mil, "密位=数值 => 数值");
        reg("TanMil", super::math::TanMil, "密位=数值 => 数值");
        reg("求和", super::math::sum_value, "数值=任意 ...其余 => 数值");
        reg("sum", super::math::sum, "数值=任意 ...其余 => 数值");
        reg("计数", super::math::count_value, "数值=任意 ...其余 => 数值");
        reg("count", super::math::count, "数值=任意 ...其余 => 数值");
        reg("平均值", super::math::mean_value, "数值=任意 ...其余 => 数值");
        reg("mean", super::math::mean, "数值=任意 ...其余 => 数值");
        reg("中位数", super::math::median_value, "数值=任意 ...其余 => 数值");
        reg("median", super::math::median, "数值=任意 ...其余 => 数值");
        reg("方差", super::math::variance_value, "数值=任意 ...其余 => 数值");
        reg("variance", super::math::variance, "数值=任意 ...其余 => 数值");
        reg("标准差", super::math::stddev_value, "数值=任意 ...其余 => 数值");
        reg("stddev", super::math::stddev, "数值=任意 ...其余 => 数值");
        reg("净现值", super::math::npv_value, "折现率=数值 现金流=任意 ...其余 => 数值");
        reg("NPV", super::math::NPV, "折现率=数值 现金流=任意 ...其余 => 数值");
        reg("内部收益率", super::math::irr_value, "现金流=任意 ...其余 => 数值");
        reg("IRR", super::math::IRR, "现金流=任意 ...其余 => 数值");
        reg("复数加", super::math::complex_add, "实部1=任意 虚部1=任意 实部2=任意 虚部2=任意 => 文本");
        reg("复数减", super::math::complex_sub, "实部1=任意 虚部1=任意 实部2=任意 虚部2=任意 => 文本");
        reg("复数乘", super::math::complex_mul, "实部1=任意 虚部1=任意 实部2=任意 虚部2=任意 => 文本");
        reg("复数除", super::math::complex_div, "实部1=任意 虚部1=任意 实部2=任意 虚部2=任意 => 文本");
        reg("复数模", super::math::complex_abs, "实部=数值 虚部=数值 => 数值");
        reg("复数共轭", super::math::complex_conj, "实部=数值 虚部=数值 => 文本");
        reg("矩阵加", super::math::matrix_add, "矩阵A=JSON 矩阵B=JSON => JSON");
        reg("矩阵减", super::math::matrix_sub, "矩阵A=JSON 矩阵B=JSON => JSON");
        reg("矩阵乘", super::math::matrix_mul, "矩阵A=JSON 矩阵B=JSON => JSON");
        reg("矩阵转置", super::math::matrix_transpose, "矩阵=JSON => JSON");
        reg("矩阵行列式", super::math::matrix_det, "矩阵=JSON => 数值");
        reg("矩阵逆", super::math::matrix_inv, "矩阵=JSON => JSON");
    });
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 数组创建 ----
        reg("数组", super::array::create::array_new, "文本=文本 => JSON");
        reg("数组解析", super::array::create::array_parse, "文本=文本 => JSON");
        reg("数组全零", super::array::create::array_zeros, "...形状 => JSON");
        reg("数组全一", super::array::create::array_ones, "...形状 => JSON");
        reg("数组填充", super::array::create::array_fill, "值=数值 ...形状 => JSON");
        reg("数组等差", super::array::create::array_arange, "起点=数值 终点=数值 步长=数值? => JSON");
        reg("数组等分", super::array::create::array_split_equal, "起点=数值 终点=数值 个数=数值 => JSON");
        reg("数组单位阵", super::array::create::array_identity, "行=数值 列=数值? => JSON");
        reg("数组对角", super::array::create::array_diag, "数组=JSON => JSON");
        reg("数组形状", super::array::create::array_shape, "数组=JSON => JSON");
        reg("数组维度", super::array::create::array_ndim, "数组=JSON => 数值");
        reg("数组元素数", super::array::create::array_size, "数组=JSON => 数值");
        reg("数组变形", super::array::create::array_reshape, "数组=JSON ...形状 => JSON");
        reg("数组展平", super::array::create::array_flatten, "数组=JSON => JSON");
        reg("数组转置", super::array::create::array_transpose, "数组=JSON ...轴 => JSON");
        reg("数组拼接", super::array::create::array_concat, "数组=JSON ...其余 => JSON");
        reg("数组按轴拼接", super::array::create::array_concat_axis, "轴=任意 数组=JSON ...其余 => JSON");
        reg("数组堆叠", super::array::create::array_stack, "数组=JSON ...其余 => JSON");
        reg("数组拆分", super::array::create::array_split, "数组=JSON 份数=数值 轴=任意? => JSON");
        reg("数组重复", super::array::create::array_repeat, "数组=JSON 次数=数值 轴=任意? => JSON");
        reg("数组追加", super::array::create::array_append, "数组=JSON 值=JSON => JSON");
        reg("数组删除", super::array::create::array_delete, "数组=JSON 索引=数值 轴=任意? => JSON");
        reg("数组取", super::array::create::array_get, "数组=JSON ...索引 => JSON|数值");
        reg("数组切片", super::array::create::array_slice, "一维数组=JSON 起=任意? 止=任意? 步长=任意? => JSON");
        reg("数组反转", super::array::create::array_reverse, "数组=JSON 轴=任意? => JSON");
        reg("数组掩码", super::array::create::array_mask, "数组=JSON 条件数组=JSON => JSON");
        reg("数组条件选择", super::array::create::array_where, "条件=JSON 真值=JSON 假值=JSON => JSON");
        reg("数组非零", super::array::create::array_nonzero, "数组=JSON => JSON");
        reg("数组查找", super::array::create::array_find, "数组=JSON 值=数值 => 数值");
        reg("数组排序", super::array::create::array_sort, "数组=JSON 轴=任意? 降序=布尔? => JSON");
        reg("数组排序索引", super::array::create::array_argsort, "数组=JSON 轴=任意? 降序=布尔? => JSON");
        reg("数组唯一值", super::array::create::array_unique_values, "数组=JSON => JSON");
        reg("数组去重", super::array::create::array_unique, "数组=JSON => JSON");
        reg("数组文本", super::array::create::array_to_text, "数组=JSON 小数位=数值? => 文本");
        // ---- 数组运算 ----
        reg("数组加", super::array::ops::array_add, "数组1=JSON 数组2=JSON => JSON");
        reg("数组减", super::array::ops::array_sub, "数组1=JSON 数组2=JSON => JSON");
        reg("数组乘", super::array::ops::array_mul, "数组1=JSON 数组2=JSON => JSON");
        reg("数组除", super::array::ops::array_div, "数组1=JSON 数组2=JSON => JSON");
        reg("数组整除", super::array::ops::array_floor_div, "数组1=JSON 数组2=JSON => JSON");
        reg("数组取余", super::array::ops::array_rem, "数组1=JSON 数组2=JSON => JSON");
        reg("数组幂", super::array::ops::array_pow, "数组1=JSON 数组2=JSON => JSON");
        reg("数组取负", super::array::ops::array_neg, "数组=JSON => JSON");
        reg("数组绝对值", super::array::ops::array_abs, "数组=JSON => JSON");
        reg("数组平方根", super::array::ops::array_sqrt, "数组=JSON => JSON");
        reg("数组平方", super::array::ops::array_square, "数组=JSON => JSON");
        reg("数组指数", super::array::ops::array_exp, "数组=JSON => JSON");
        reg("数组自然对数", super::array::ops::array_ln, "数组=JSON => JSON");
        reg("数组对数", super::array::ops::array_log, "数组=JSON 底数=数值? => JSON");
        reg("数组正弦", super::array::ops::array_sin, "数组=JSON => JSON");
        reg("数组余弦", super::array::ops::array_cos, "数组=JSON => JSON");
        reg("数组正切", super::array::ops::array_tan, "数组=JSON => JSON");
        reg("数组反正弦", super::array::ops::array_arcsin, "数组=JSON => JSON");
        reg("数组反余弦", super::array::ops::array_arccos, "数组=JSON => JSON");
        reg("数组反正切", super::array::ops::array_arctan, "数组=JSON => JSON");
        reg("数组双曲正弦", super::array::ops::array_sinh, "数组=JSON => JSON");
        reg("数组双曲余弦", super::array::ops::array_cosh, "数组=JSON => JSON");
        reg("数组双曲正切", super::array::ops::array_tanh, "数组=JSON => JSON");
        reg("数组向下取整", super::array::ops::array_floor, "数组=JSON => JSON");
        reg("数组向上取整", super::array::ops::array_ceil, "数组=JSON => JSON");
        reg("数组四舍五入", super::array::ops::array_round, "数组=JSON => JSON");
        reg("数组取整", super::array::ops::array_trunc, "数组=JSON => JSON");
        reg("数组符号", super::array::ops::array_sign, "数组=JSON => JSON");
        reg("数组裁剪", super::array::ops::array_clip, "数组=JSON 最小值=数值 最大值=数值 => JSON");
        reg("数组大于", super::array::ops::array_gt, "数组1=JSON 数组2=JSON => JSON");
        reg("数组小于", super::array::ops::array_lt, "数组1=JSON 数组2=JSON => JSON");
        reg("数组大于等于", super::array::ops::array_ge, "数组1=JSON 数组2=JSON => JSON");
        reg("数组小于等于", super::array::ops::array_le, "数组1=JSON 数组2=JSON => JSON");
        reg("数组等于", super::array::ops::array_eq, "数组1=JSON 数组2=JSON => JSON");
        reg("数组不等于", super::array::ops::array_ne, "数组1=JSON 数组2=JSON => JSON");
        reg("数组近似相等", super::array::ops::array_isclose, "数组1=JSON 数组2=JSON 绝对容差=数值? 相对容差=数值? => JSON");
        reg("数组逻辑与", super::array::ops::array_logical_and, "数组1=JSON 数组2=JSON => JSON");
        reg("数组逻辑或", super::array::ops::array_logical_or, "数组1=JSON 数组2=JSON => JSON");
        reg("数组逻辑异或", super::array::ops::array_logical_xor, "数组1=JSON 数组2=JSON => JSON");
        reg("数组逻辑非", super::array::ops::array_logical_not, "数组=JSON => JSON");
        reg("数组逐元素最大", super::array::ops::array_maximum, "数组1=JSON 数组2=JSON => JSON");
        reg("数组逐元素最小", super::array::ops::array_minimum, "数组1=JSON 数组2=JSON => JSON");
        reg("数组求和", super::array::ops::array_sum, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组乘积", super::array::ops::array_prod, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组平均值", super::array::ops::array_mean, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组最大值", super::array::ops::array_max, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组最小值", super::array::ops::array_min, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组最大值下标", super::array::ops::array_argmax, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组最小值下标", super::array::ops::array_argmin, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组极差", super::array::ops::array_ptp, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组全部", super::array::ops::array_all, "数组=JSON 轴=任意? => 布尔|JSON");
        reg("数组任意", super::array::ops::array_any, "数组=JSON 轴=任意? => 布尔|JSON");
        reg("数组累计和", super::array::ops::array_cumsum, "数组=JSON 轴=任意? => JSON");
        reg("数组累计乘积", super::array::ops::array_cumprod, "数组=JSON 轴=任意? => JSON");
        reg("数组范数", super::array::ops::array_norm, "数组=JSON 阶=文本? 轴=任意? => JSON|数值");
        // ---- 数组统计 ----
        reg("数组中位数", super::array::stats::array_median, "数组=JSON 轴=任意? => JSON|数值");
        reg("数组分位数", super::array::stats::array_quantile, "数组=JSON 分位=数值 轴=任意? => JSON|数值");
        reg("数组方差", super::array::stats::array_var, "数组=JSON 轴=任意? 自由度=数值? => JSON|数值");
        reg("数组标准差", super::array::stats::array_std, "数组=JSON 轴=任意? 自由度=数值? => JSON|数值");
        reg("数组协方差", super::array::stats::array_cov, "二维数组=JSON 自由度=数值? => JSON");
        reg("数组相关系数", super::array::stats::array_corrcoef, "二维数组=JSON => JSON");
        reg("数组直方图", super::array::stats::array_histogram, "数组=JSON 箱数=数值 最小=数值? 最大=数值? => JSON");
        reg("数组随机", super::array::stats::array_random, "...形状 => JSON");
        reg("数组随机均匀", super::array::stats::array_random_uniform, "低=数值 高=数值 ...形状 => JSON");
        reg("数组随机正态", super::array::stats::array_random_normal, "均值=数值 标准差=数值 ...形状 => JSON");
        reg("数组随机整数", super::array::stats::array_random_int, "下界=数值 上界=数值 ...形状 => JSON");
        reg("数组随机选择", super::array::stats::array_random_choice, "数组=JSON 个数=数值 有放回=布尔? => JSON");
        reg("数组打乱", super::array::stats::array_shuffle, "数组=JSON => JSON");
        // ---- 线性代数 ----
        reg("数组点积", super::array::linalg::array_dot, "数组1=JSON 数组2=JSON => 数值");
        reg("数组矩阵乘", super::array::linalg::array_matmul, "矩阵1=JSON 矩阵2=JSON => JSON");
        reg("数组外积", super::array::linalg::array_outer, "数组1=JSON 数组2=JSON => JSON");
        reg("数组行列式", super::array::linalg::array_det, "方阵=JSON => 数值");
        reg("数组逆矩阵", super::array::linalg::array_inv, "方阵=JSON => JSON");
        reg("数组解方程", super::array::linalg::array_solve, "系数方阵=JSON 右端项=JSON => JSON");
        reg("数组最小二乘", super::array::linalg::array_lstsq, "系数矩阵=JSON 观测值=JSON => JSON");
        reg("数组迹", super::array::linalg::array_trace, "二维数组=JSON => 数值");
        reg("数组特征值", super::array::linalg::array_eigvals, "对称方阵=JSON => JSON");
        reg("数组特征分解", super::array::linalg::array_eig, "对称方阵=JSON => JSON");
        reg("数组秩", super::array::linalg::array_rank, "二维数组=JSON => 数值");
        // ---- 高阶函数 ----
        reg("数组映射", super::array::hof::map, "数组=JSON 回调=任意 => JSON");
        reg("数组过滤", super::array::hof::filter, "数组=JSON 回调=任意 => JSON");
        reg("数组归约", super::array::hof::reduce, "数组=JSON 初始值=任意 回调=任意 => JSON");
        reg("数组排序By", super::array::hof::sort_by, "数组=JSON 回调=任意 降序=布尔? => JSON");
        reg("数组排序键", super::array::hof::sort_by_key, "数组=JSON 字段=文本? 降序=布尔? => JSON");
    });
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 随机 ----
        reg("设置随机种子", super::rand::rand_seed, "种子=任意?");
        reg("随机种子", super::rand::rand_seed, "种子=任意?");
        reg("seed", super::rand::rand_seed, "种子=任意?");
        reg("随机小数", super::rand::rand_float, "最小值=数值? 最大值=数值? => 数值");
        reg("randfloat", super::rand::rand_float, "最小值=数值? 最大值=数值? => 数值");
        reg("正态分布", super::rand::rand_normal, "均值=数值? 标准差=数值? => 数值");
        reg("normal", super::rand::rand_normal, "均值=数值? 标准差=数值? => 数值");
        reg("指数分布", super::rand::rand_exp_dist, "λ=数值|文本? => 数值");
        reg("expdist", super::rand::rand_exp_dist, "平均值=数值? => 数值");
        reg("随机文本", super::rand::rand_string, "文本=文本 分隔符=文本? => 文本");
        reg("随机数", super::rand::do_rand_num, "最小值=数值 最大值=数值 => 数值");
        reg("随机大小字母", super::rand::random_mixed_case, "个数=任意 => 文本");
        reg("随机大写字母", super::rand::random_upper, "个数=任意 => 文本");
        reg("随机小写字母", super::rand::random_lower, "个数=任意 => 文本");
        reg("随机大小字母数字", super::rand::random_mixed_alnum, "个数=任意 => 文本");
        reg("随机小写字母数字", super::rand::random_lower_alnum, "个数=任意 => 文本");
        reg("随机大写字母数字", super::rand::random_upper_alnum, "个数=任意 => 文本");
        reg("随机数字", super::rand::random_digit, "个数=任意 => 文本");
    });

    // ========================================================================
    // 编解码（Codec）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Codec), || {
        // ---- 编码 ----
        reg("编码", super::encode::encode_bytes, "编码名=文本 内容=字节|文本 => 文本");
        reg("解码", super::encode::decode_bytes, "编码名=文本 内容=字节|文本 => 文本|字节");
        reg("MD5编码", super::encode::md5_encode, "内容=文本 => 文本");
        reg("B64编码", super::encode::b64_encode, "内容=字节 => 文本");
        reg("B64解码", super::encode::b64_decode, "内容=文本 => 文本|字节");
        reg("URL编码", super::encode::url_encode, "内容=文本 => 文本");
        reg("URL解码", super::encode::url_decode, "内容=文本 => 文本");
        reg("URL链接编码", super::encode::url_path_encode, "url=文本 => 文本");
        reg("URL规范编码", super::encode::url_rfc3986_encode, "内容=字节 => 文本");
        reg("URL链接解码", super::encode::url_path_decode, "url=文本 => 文本");
        reg("sha256", super::encode::sha256, "文本=字节 => 字节");
        reg("sha512", super::encode::sha512, "文本=字节 => 字节");
        reg("SHA512", super::encode::SHA512, "文本=文本 => 文本");
        reg("字节转文本", super::encode::bytes_to_text, "字节=字节 => 文本");
        reg("文本转字节", super::encode::text_to_bytes, "文本=字节 => 字节");
        reg("是文本字节", super::encode::is_text_bytes, "字节=字节 => 布尔");
        reg("字节截取", super::encode::bytes_slice, "字节=字节 起=数值 长=数值? => 字节");
        reg("sha1", super::encode::sha1, "文本=字节 => 字节");
        reg("HMAC_SHA1", super::encode::HMAC_SHA1, "密钥=字节 消息=字节 => 字节");
        reg("HMAC_SHA256", super::encode::HMAC_SHA256, "密钥=字节 消息=字节 => 字节");
        reg("HMAC_SHA512", super::encode::HMAC_SHA512, "密钥=字节 消息=字节 => 字节");
        reg("PBKDF2", super::encode::PBKDF2, "密码=字节 盐=字节 迭代次数=数值 输出字节数=数值 算法=文本? => 字节");
        reg("整数转字节", super::encode::int_to_bytes, "整数=数值 宽度=数值? => 字节");
        reg("整数转字节大端", super::encode::int_to_bytes_be, "整数=数值 宽度=数值? => 字节");
        reg("字节长度", super::encode::bytes_len, "字节=字节 => 数值");
        reg("字节转整数", super::encode::bytes_to_int, "字节=字节 起始=数值? 长度=数值? 大端=布尔? => 数值");
        reg("字节拼接", super::encode::bytes_concat, "字节1=字节 字节2=字节 ...其余 => 字节");
        reg("重复字节", super::encode::repeat_bytes, "字节=字节 次数=数值 => 字节");
        reg("浮点转字节", super::encode::float_to_bytes, "数值=任意 大端=布尔? => 字节");
        reg("字节转浮点", super::encode::bytes_to_float, "字节=字节 起始=数值? 大端=布尔? => 数值");
        reg("MD转义", super::encode::markdown_escape, "文本=文本 => 文本");
        reg("MIME类型", super::encode::mime_type_of, "后缀或路径=文本 => 文本");
        reg("加密词库", super::encode::dic_encrypt, "路径=文本 => 布尔");
        // ---- 加密 ----
        reg("AES_CBC加密", super::crypto::aes_cbc_encrypt, "密钥=字节 IV=字节 明文=文本 => 文本");
        reg("AES_CBC解密", super::crypto::aes_cbc_decrypt, "密钥=字节 IV=字节 密文=文本 => 文本");
        reg("AES_CBC解密原始", super::crypto::aes_cbc_decrypt_raw, "密钥=字节 IV=字节 密文=文本 => 字节");
        reg("AES_CBC加密原始", super::crypto::aes_cbc_encrypt_raw, "密钥=字节 IV=字节 明文=字节 => 文本");
        reg("AES_ECB加密原始", super::crypto::aes_ecb_encrypt_raw, "密钥=字节 明文=字节 => 字节");
        reg("AES_ECB解密原始", super::crypto::aes_ecb_decrypt_raw, "密钥=字节 密文=字节 => 字节");
        reg("AES_GCM加密", super::crypto::aes_gcm_encrypt, "密钥=字节 明文=文本 => 文本");
        reg("AES_GCM解密", super::crypto::aes_gcm_decrypt, "密钥=字节 密文=文本 => 文本");
        reg("ChaCha20_Poly1305加密", super::crypto::chacha20_poly1305_encrypt, "密钥=字节 明文=文本 => 文本");
        reg("ChaCha20_Poly1305解密", super::crypto::chacha20_poly1305_decrypt, "密钥=字节 密文=文本 => 文本");
        reg("AES_CTR加密", super::crypto::aes_ctr_encrypt, "密钥=字节 IV=字节 明文=文本 => 文本");
        reg("AES_CTR解密", super::crypto::aes_ctr_decrypt, "密钥=字节 IV=字节 密文=文本 => 文本");
        reg("RSA生成密钥", super::crypto::rsa_keygen, "位数=任意? => JSON");
        reg("RSA加密", super::crypto::rsa_encrypt, "公钥=文本 明文=文本 => 文本");
        reg("RSA解密", super::crypto::rsa_decrypt, "私钥=文本 密文=文本 => 文本");
        reg("Ed25519种子大小", super::crypto::ed25519_seed_len, "=> 数值");
        reg("Ed25519生成密钥", super::crypto::ed25519_keygen, "=> JSON");
        reg("Ed25519从种子生成密钥", super::crypto::ed25519_key_from_seed, "种子=字节 => JSON");
        reg("Ed25519签名", super::crypto::ed25519_sign, "私钥=字节 消息=字节 => 字节");
        reg("Ed25519验证签名", super::crypto::ed25519_verify, "公钥=字节 消息=字节 签名=字节 => 布尔");
        reg("Ed25519公钥转换为Curve25519", super::crypto::ed25519_pubkey_to_curve25519, "公钥=字节 => 字节");
        reg("Ed25519私钥转换为Curve25519", super::crypto::ed25519_privkey_to_curve25519, "私钥=字节 => 字节");
        reg("Ed25519从Curve25519生成密钥", super::crypto::ed25519_key_from_curve25519, "私钥=字节 公钥=字节 => JSON");
        // ---- 鉴权 ----
        reg("令牌签发", super::auth::token_sign, "载荷=文本 密钥=文本 有效期=数值? 签发者=文本? => 文本");
        reg("令牌校验", super::auth::token_verify, "令牌=文本 密钥=文本 签发者=文本? => JSON");
        reg("令牌载荷", super::auth::token_payload, "令牌=文本 => JSON");
        reg("动态口令", super::auth::totp_code, "密钥=文本 时间戳=文本? 步长=数值? 位数=数值? => 文本");
        reg("动态口令校验", super::auth::totp_verify, "密钥=文本 口令=文本 时间戳=数值? 步长=数值? 位数=数值? => 布尔");
        reg("密码哈希", super::auth::password_hash, "密码=文本 => 文本");
        reg("密码校验", super::auth::password_verify, "密码=文本 哈希=文本 => 布尔");
        reg("随机令牌", super::auth::random_token, "字节数=文本? => 文本");
        reg("随机字节", super::auth::random_bytes, "字节数=文本? => 字节");
        reg("随机整数", super::auth::random_int, "最小值=任意 最大值=任意 => 数值");
    });

    // ========================================================================
    // 文件（Io）
    // ========================================================================
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Io).desktop(), || {
        // ---- 压缩归档 ----
        reg("压缩包列表", super::archive::list, "压缩包路径=任意 => JSON");
    });
    with_scope(Scope::new(BuiltinCategory::Io), || {
        super::file::setup();
        // ---- 文件 ----
        reg("读", super::file::read_file_key, "路径=文本 键=文本? 默认值=文本? => 文本|JSON");
        reg_void("写", super::file::write_file_key, "路径=文本 键=文本 数据=文本");
        reg("读写", super::file::read_write_key, "路径=文本 键=文本 默认值=文本? => 文本");
        reg_void("写文件", super::file::write_file, "路径=文本 数据=文本");
        reg_void("追加写文件", super::file::append_text_file, "路径=文本 内容=文本");
        reg("读文件", super::file::read_file, "路径=文本 默认值=文本? => 文本|字节");
        reg("读字节", super::file::read_file_bytes, "路径=文本 => 字节");
        reg("读文件范围", super::file::read_file_range, "路径=文本 起始字节=数值 长度=数值 => 字节");
        reg("读文件_随机一行", super::file::file_random_line, "路径=文本 默认值=文本? => 文本");
        reg("读文件_行数", super::file::file_line_count, "路径=文本 默认值=文本? => 数值");
        reg("读文件行", super::file::read_file_lines, "路径=文本 起始行=数值 行数=数值 默认值=文本? => JSON");
        reg("读文件MD5", super::file::file_md5, "路径=文本 => 文本");
        reg("读文件SHA256", super::file::file_sha256, "路径=文本 => 文本");
        reg("读文件SHA512", super::file::file_sha512, "路径=文本 => 文本");
        reg("文件后缀", super::file::file_suffix, "路径=文本 => 文本");
        reg("存在文件", super::file::file_exists, "路径=文本 => 布尔");
        reg("存在文件夹", super::file::dir_exists, "路径=文本 => 布尔");
        reg("存在文件或文件夹", super::file::path_exists, "路径=文本 => 布尔");
        reg_void("设置工作目录", super::file::set_work_dir, "目录=文本");
        reg_void("创建文件夹", super::file::create_dir, "路径=文本");
        reg_void("删除文件", super::file::delete_file, "路径=文本");
        reg_void("删除文件夹", super::file::delete_dir, "路径=文本");
        reg("文件夹列表", super::file::list_dirs, "目录=文本 => JSON");
        reg("目录条目", super::file::dir_entries, "目录=文本 => JSON");
        reg_void("B64写文件", super::file::b64_write_file, "路径=文本 内容=文本 追加=布尔?");
        reg_void("追加文件", super::file::append_file, "目标=文本 源=文本");
        reg("文件名", super::file::file_name, "路径=文本 => 文本");
        reg("搜索文件", super::file::search_files, "目录=文本 关键词=文本? 是否递归=布尔? 是否正则=布尔? => JSON");
        reg("文件列表", super::file::list_files, "目录=文本 => JSON");
        reg("随机文件名", super::file::random_file_name, "文件夹路径=文本 => 文本");
        reg("随机文件夹名", super::file::random_dir_name, "文件夹路径=文本 => 文本");
        reg("文件夹大小", super::file::folder_size, "路径=文本 => 数值");
        reg("文件大小", super::file::file_size, "路径=文本 => 数值");
        reg("重命名", super::file::rename_path, "路径=文本 新名称=文本 => 布尔");
        reg("复制粘贴", super::file::copy_file_or_dir, "源=文本 目标=文本 => 布尔");
        #[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
        reg("下载文件", super::file::download_file, "地址=文本 保存路径=文本 线程数=任意? 打印进度=任意? => 任务对象");
        reg("文件属性", super::file::file_attr, "路径=文本 => JSON");
        reg("设置文件属性", super::file::set_file_attr, "路径=文本 属性=文本 => 布尔");
        reg_void("追加字节", super::file::append_bytes, "路径=文本 数据=字节");
        #[cfg(not(target_arch = "wasm32"))]
        reg("创建临时目录", super::file::create_temp_dir, "前缀=文本? => 文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("临时写文件", super::file::write_temp_file, "内容=文本 扩展名=文本? => 文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("清理临时目录", super::file::cleanup_temp_dir, "路径=文本 => 布尔");
        #[cfg(not(target_arch = "wasm32"))]
        reg("加文件锁", super::file::lock_file, "路径=文本 模式=文本? 超时毫秒=数值? => 文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("释放文件锁", super::file::unlock_file, "锁编号=文本 => 布尔");
        #[cfg(not(target_arch = "wasm32"))]
        reg("打开文件", super::file::file_object::open_func, "路径=文本 模式=文本? => 文件对象");
        // ---- 路径 ----
        reg("路径合并", super::path::join, "路径=文本 ...其余 => 文本");
        reg("绝对路径", super::path::absolute, "路径=文本 => 文本");
        reg("父路径", super::path::parent, "路径=文本 层数=任意? => 文本");
        reg("路径规范", super::path::canonical, "路径=文本 => 文本");
        reg("相对路径", super::path::relative, "目标=文本 起点=文本 => 文本");
        reg("路径后缀", super::path::extension, "路径=文本 => 文本");
        reg("路径文件名", super::path::file_name, "路径=任意 => 文本");
        reg("路径目录", super::path::directory, "路径=文本 => 文本");
        super::zip::setup();
        // ---- 压缩 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("备份服务器", super::zip::backup_server, "=> 文本");
        reg("打开压缩文件", super::zip::open_zip_file, "路径=文本 ...模式 => 对象");
    });
    #[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Io).desktop().feature("notify"),
        || {
            // ---- 目录监视 ----
            reg("监视目录", super::watch::start_watch, "回调函数=任意 目录=文本? 排除文件=文本? 含内容=布尔? 内容排除=文本? => 监听对象");
        },
    );

    // ========================================================================
    // 网络（Net）
    // ========================================================================
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Net).desktop(), || {
        // ---- HTTP 服务 ----
        reg("设置头部", super::http::set_header, "头部名称=任意 值=任意");
        reg_void("设置cookie", super::http::set_cookie, "名称=文本 值=文本 有效期秒=数值? 路径=文本? HttpOnly=布尔|文本? SameSite=文本? Secure=布尔|文本?");
        reg("响应状态", super::http::response_status, "状态码=数值");
        reg("get", super::http::get, "键=任意? 默认值=任意? => 文本|JSON");
        reg("post", super::http::post, "键=文本? 默认值=文本? => 文本|JSON");
        reg("输出片段", super::http::output_chunk, "文本=文本");
        reg("输出文件", super::http::output_file, "文件路径=文本");
        reg("输出静态", super::http::output_static, "文件路径=文本 缓存秒数=文本?");
        reg("执行词库函数", super::http::exec_dic_function, "文件路径=文本 函数名=文本 ...参数 => 文本");
        reg("执行网页词库文件", super::http::exec_web_dic_file, "路径=文本 => 文本");
        reg("执行网页词库", super::http::exec_web_dic, "源码=文本 => 文本");
        reg("执行PHP网页词库", super::http::exec_php_web_dic, "源码=文本");
        reg("执行PHP网页词库文件", super::http::exec_php_web_dic_file, "路径=文本");
        reg("编译词库", super::http::compile_dic_entry, "路径=文本 => 文本");
        reg("创建执行", super::http::create_http_runner, "模式=文本? 工作目录=文本? => 执行器对象");
        // ---- 套接字 ----
        reg("创建TCP服务", super::socket::create_tcp_server, "监听地址=文本? => 服务对象");
        reg("创建TCP连接", super::socket::create_tcp_conn, "主机=文本 端口=任意 => 连接对象");
        reg("创建TLS连接", super::socket::create_tls_conn, "主机=文本 端口=任意 服务器名=文本? 证书路径=文本? ...其余 => 连接对象");
        // ---- 邮件 ----
        reg("创建邮件", super::mail::email_create, "链接=文本 端口=文本 账号=文本 密码=文本 昵称=文本? => 邮件对象");
        // ---- 服务器 ----
        reg("创建服务器", super::server::server_create, "监听地址=任意? => 服务器对象");
        reg("创建WS", super::server::ws_create, "访问路径=任意 会话入口=任意 跨域=任意? 子协议=任意? => WS对象");
        reg("终止服务器", super::server::stop_server, "延迟毫秒=文本?");
        reg("WS连接", super::server::ws_connect, "地址=文本 自动重连=布尔|文本? 心跳毫秒=任意? 请求头=任意? => WS对象");
        reg("WS广播", super::server::ws_broadcast, "路径前缀=文本 文本=文本 => 数值");
        reg("注册路由", super::server::register_route, "方法=文本 路径=文本 处理器=任意 触发词=文本? 租户=文本?");
        reg("取消路由", super::server::unregister_route, "方法=任意 路径=任意");
        // ---- 会话 ----
        reg("设置会话", super::session::save_session, "名称=任意 值=文本 有效期秒=任意?");
        reg("轮换会话", super::session::save_session, "名称=任意 值=文本 有效期秒=任意?");
        reg("读取会话", super::session::read_session, "名称=任意? => 文本");
        reg("删除会话", super::session::delete_session, "名称=任意?");
        reg("CSRF令牌", super::session::csrf_token, "=> 文本");
        reg("CSRF校验", super::session::csrf_check, "令牌=文本 => 布尔");
        reg("CSRF校验请求", super::session::csrf_check_request, "=> 布尔");
        reg("cookie", super::session::read_cookie, "名称=文本 默认值=文本? => 文本");
        reg("登录检查", super::session::login_check, "账号=文本 最多失败次数=数值? 窗口秒=数值? => 文本");
        reg("登录失败", super::session::login_failed, "账号=文本 最多失败次数=数值? => 数值");
        reg("登录成功", super::session::login_success, "账号=文本");
        // ---- 通道 ----
        reg("创建通道", super::channel::create_channel, "容量=数值? 名称=文本? => 对象");
        reg("选择通道", super::channel::select, "通道=任意 ...超时毫秒 => JSON|文本");
        // ---- 机器人 ----
        reg("注册机器人", super::bot::bot_register, "平台=文本 账号=文本 启动=布尔? 管理词库=文本?");
        reg("机器人状态", super::bot::bot_status, "平台=文本 账号=文本 运行状态=任意 昵称=文本 头像=文本 最后错误=文本");
        reg("取机器人状态", super::bot::get_bot_status, "平台=文本 账号=文本 => JSON");
        reg("重载机器人", super::bot::bot_reload, "平台=文本 配置=文本?");
        reg("机器人移除", super::bot::bot_remove, "平台=文本 账号=文本");
    });
    #[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Net)
            .desktop()
            .feature("http-client"),
        || {
            // ---- HTTP 客户端 ----
            reg("访问", super::net::access_get, "url=文本 请求头=任意? => 文本|字节");
            reg("访问POST", super::net::access_post, "url=文本 数据=文本 请求头=任意? => 文本|字节");
            reg("访问上传", super::net::access_upload, "url=文本 字段名=文本 文件名=文本 数据=文本 请求头=任意? 附加字段=任意? => 文本|字节");
            reg("访问方法", super::net::access_method, "方法=文本 url=文本 数据=文本? 请求头=任意? => 文本|字节");
            reg("访问转发", super::net::request_forward, "url=文本 => 文本");
            reg("创建访问", super::net::new_request, "url=文本 => 访问对象");
            reg("腾讯接口", super::net::tencent_get_api, "SecretId=文本 SecretKey=文本 域名=文本 服务=文本 接口=文本 版本=文本 地域=文本? => 接口对象");
        },
    );
    #[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Net).desktop().feature("dns"),
        || {
            // ---- DNS ----
            reg("解析域名", super::dns::dns_resolve, "域名=文本 记录类型=文本? => JSON");
            reg("域名解析", super::dns::dns_resolve, "域名=文本 记录类型=文本? => JSON");
            reg("DNS解析", super::dns::dns_resolve, "域名=文本 记录类型=文本? => JSON");
        },
    );

    // ========================================================================
    // 数据（Data）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Data), || {
        // ---- 配置 ----
        reg("读配置", super::config::config_read, "配置文件=文本 键=文本? 默认值=文本? => 文本|JSON");
        reg("读配置文本", super::config::config_read_text, "文本=文本 格式=文本 键=文本? 默认值=文本? => 文本|JSON");
        reg("配置值", super::config::config_value, "配置文件=文本 键=文本 默认值=文本? => 文本|数值|布尔|JSON");
        reg("配置节", super::config::config_section, "配置文件=文本 前缀=文本 => JSON");
        reg_void("删配置节", super::config::config_section_delete, "配置文件=文本 节名=文本");
        reg_void("写配置", super::config::config_write, "配置文件=文本 键=文本 值=文本?");
        reg("校验配置", super::config::config_validate, "配置文件=文本 规则=任意 => JSON");
        reg("配置密钥", super::config::config_secret, "配置文件=文本 键=文本 => 文本");
        // ---- JSON ----
        reg("JSON解析", super::json::query_json, "JSON=文本 键=任意 ...其余 => JSON");
        reg("json解析", super::json::query_json, "文本=文本 路径=任意 ...其余");
        reg("JSON判断", super::json::is_json_fn, "JSON=JSON => 布尔");
        reg("JSON设置", super::json::json_set, "JSON=JSON 键=任意 值=任意 ...其余 => JSON");
        reg("JSON设置文本", super::json::json_set_text, "JSON=JSON 键=任意 值=任意 ...其余 => JSON");
        reg("JSON追加", super::json::json_add, "容器=任意 键=文本 值=任意? => JSON");
        reg("JSON追加文本", super::json::json_add_text, "容器=JSON 键=文本 值=任意? => JSON");
        reg("JSON删", super::json::json_delete, "JSON=任意 键=任意 ...其余 => JSON");
        reg("JSON删值", super::json::json_delete_value, "数组=任意 值=任意 ...其余 => JSON");
        reg("JSON存在", super::json::json_is_key, "JSON=JSON 键=文本 => 布尔");
        reg("JSON长度", super::json::json_len, "JSON=JSON => 数值");
        reg("JSON全部键", super::json::json_keys, "JSON=JSON? => JSON");
        reg("JSON美化", super::json::json_pretty_print, "JSON=JSON 缩进=文本? => 文本");
        reg("JSON重名解析", super::json::json_query_by_name, "JSON=文本 路径=文本 => JSON");
        reg("JSON查找文本", super::json::json_find_text, "JSON=JSON 文本=文本 => 数值|文本");
        reg("JSON模糊查找文本", super::json::json_fuzzy_find_text, "JSON=JSON 文本=文本 => 数值|文本");
        reg("JSON正则查找文本", super::json::json_regex_find_text, "JSON=JSON 正则表达式=任意 => 数值|文本");
        reg("JSON拆分", super::json::json_split, "JSON=JSON 数量=任意 => JSON");
        reg("校验JSON", super::json::json_validate, "数据=任意 模式=任意 => JSON");
        reg("json校验", super::json::json_validate, "数据=任意 模式=任意 => JSON");
        reg("JSON模式", super::json::json_schema_of_type, "类型表达式=文本 => JSON");
        reg("json模式", super::json::json_schema_of_type, "类型表达式=文本 => JSON");
        // ---- XML ----
        reg("XML解析", super::xml::xml_parse, "XML文本=文本 => JSON");
        reg("XML生成", super::xml::xml_generate, "节点对象=JSON => 文本");
        // ---- TOML ----
        reg("TOML解析", super::toml_doc::toml_parse, "源码=文本 => JSON");
        reg("TOML生成", super::toml_doc::toml_generate, "配置对象=任意 => 文本");
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Data).desktop(), || {
        super::db::setup();
        // ---- 数据库 ----
        reg("打开数据库", super::db::open_database, "类型=文本? 路径=文本? 失败默认值=文本? => 连接对象");
        // ---- SQLite ----
        #[cfg(feature = "sqlite")]
        reg("打开sqlite", super::db::sqlite::sqlite_open, "文件路径=文本? 失败默认值=文本? => 连接对象");
        #[cfg(feature = "sqlite")]
        reg("读sqlite", super::db::sqlite::sqlite_read, "文件路径=文本 键=文本? 默认值=文本? => 文本|JSON");
        #[cfg(feature = "sqlite")]
        reg("写sqlite", super::db::sqlite::sqlite_write, "文件路径=文本 键=文本 值=文本?");
    });

    // ========================================================================
    // 媒体（Media）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Media), || {
        // ---- 二维码 ----
        reg("二维码矩阵", super::qr::qr_matrix, "文本=文本 纠错级别=文本? => JSON");
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Media).desktop(), || {
        // ---- 音频 ----
        reg("播放声音", super::audio::play, "文件路径=文本 音量=任意?");
        reg("停止声音", super::audio::stop, None);
    });
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media)
            .desktop()
            .feature("image"),
        || {
            // ---- 图片 ----
            reg("创建画布", super::image::create_canvas, "高=任意 宽=任意 背景色=任意? 图片=任意? => 画布对象");
            reg("获取画笔颜色", super::image::get_brush_color, "红=任意? 绿=数值? 蓝=数值? 透明度=数值? => 文本");
            reg("写图片", super::image::write_image, "文件路径=文本 数据=文本 => 字节");
            reg("读图片", super::image::read_image, "文件路径=文本 默认值=文本? => 文本");
            reg("GIF拆帧", super::image::gif_split_frames, "图片=任意 => JSON");
            reg("图片相似度", super::image::image_similarity, "图片1=任意 图片2=任意 => 数值");
            reg("图片最多颜色", super::image::image_dominant_color, "图片=任意 => 文本");
            reg("图片平均颜色", super::image::image_average_color, "图片=任意 => 文本");
        },
    );
    #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media).desktop().feature("ui"),
        || {
            // ---- 窗口组件 ----
            reg("创建窗口", super::ui::builder::window_new, "标题=文本? => 窗口对象");
            reg("等待垂直同步", super::ui::wait_vsync, None);
            reg("屏幕尺寸", super::ui::screen_size, "=> 文本");
            reg("屏幕列表", super::ui::screen_list, "=> 文本");
        },
    );

    // ========================================================================
    // 系统（System）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::System), || {
        // ---- 日志 ----
        reg("日志", super::log::log_print, "内容=文本 级别=文本?");
        reg("打印", super::log::print_text, "内容=任意 ...其余");
        reg("控制台日志", super::log::console_log, "起始行=任意? 行数=任意? => JSON");
        reg("清空控制台日志", super::log::clear_console_log, None);
        reg("执行命令", super::log::exec_command, "命令=任意 ...其余 => 文本");
        reg("写日志", super::log::write_log, "级别=文本 消息=文本 字段=任意?");
        reg("日志级别", super::log::log_level, "=> 文本");
        reg("设置日志级别", super::log::set_log_level, "级别=文本 => 文本");
        reg("设置日志格式", super::log::set_log_format, "格式=文本 => 文本");
        reg("设置日志文件", super::log::set_log_file, "文件路径=文本 最大字节=文本? 保留个数=文本? => 文本");
        reg("关闭日志文件", super::log::close_log_file, None);
        reg("开始追踪", super::log::start_trace, "名称=文本 => 文本");
        reg("结束追踪", super::log::end_trace, "=> 文本");
        reg("追踪编号", super::log::trace_id, "=> 文本");
        reg("开始Span", super::log::start_span, "名称=文本 => 文本");
        reg("结束Span", super::log::end_span, "=> 文本");
        // ---- 内存 ----
        reg("内存用量", super::memory::memory_usage, "=> 数值");
        reg("内存上限", super::memory::memory_limit, "=> 数值");
        // ---- 监控 ----
        reg("开启运行监听", super::monitor::open_runtime_watch, "=> JSON");
        reg("关闭运行监听", super::monitor::close_runtime_watch, "=> JSON");
        reg("运行监听状态", super::monitor::runtime_watch_status, "=> JSON");
        reg("运行监听数据", super::monitor::runtime_watch_data, "=> JSON");
        reg("清空运行监听", super::monitor::clear_runtime_watch, "=> JSON");
        // ---- 信息 ----
        reg("比较最新版本号", super::info::compare_latest_version, "本地版本=文本 远端版本=文本 => 布尔");
        reg("环境变量", super::info::env_var, "名称=文本 默认值=文本? => 文本");
        reg("主机", super::info::host_query, "查询项=文本 => 文本|数值|JSON");
        // ---- 命令 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("启动进程", super::cmd::spawn_process, "程序=文本 ...参数 => JSON");
        #[cfg(not(target_arch = "wasm32"))]
        reg("进程列表", super::cmd::process_list, "过滤文本=文本? => JSON");
        #[cfg(not(target_arch = "wasm32"))]
        reg("进程信息", super::cmd::process_info, "pid=任意 => JSON");
        #[cfg(not(target_arch = "wasm32"))]
        reg("结束进程", super::cmd::kill_process, "pid=任意 强制=布尔? => 布尔");
        reg("创建终端", super::cmd::create_terminal, "程序=文本 ...参数 => 终端对象");
        reg("创建Shell终端", super::cmd::create_shell_terminal, "命令=文本 ...其余 => 终端对象");
        reg("MC终端颜色", super::cmd::mc_terminal_color, "文本=文本 => 文本");
        reg("输入", super::cmd::terminal_input, "=> 文本");
        // ---- 时间 ----
        reg("当前时间戳", super::time::current_timestamp, "=> 数值");
        reg("高精度时间", super::time::high_precision_time, "=> 数值");
        reg("时间戳转时间", super::time::timestamp_to_time, "时间戳=文本 格式=文本? => 文本");
        reg("时间转时间戳", super::time::time_to_timestamp, "时间文本=文本 格式=文本? => 数值");
        reg("时间间隔", super::time::time_since, "开始时间=任意 => 文本");
        reg("当前日期", super::time::current_date, "=> 文本");
        reg("当前时间", super::time::current_time, "=> 文本");
        reg("时间解析", super::time::time_parse, "时间文本=文本 格式=文本? => 数值");
        reg("时间格式化", super::time::time_format, "时间=任意 格式=文本? => 文本|JSON");
        reg("时间加减", super::time::time_add, "时间=时间 数量=数值 单位=文本 格式=文本? => 文本");
        reg("时间戳加减", super::time::time_add_ts, "时间戳=时间 数量=文本 单位=文本 => 数值");
        reg("时间差", super::time::time_diff, "开始时间=时间 结束时间=时间 单位=文本? => 数值");
        reg("时间比较", super::time::time_cmp, "时间甲=时间 时间乙=时间 => 数值");
        reg("工作日加减", super::time::workday_add, "日期=时间 天数=文本 => 文本");
        reg("是否周末", super::time::is_weekend, "日期=时间 => 布尔");
        reg("月初", super::time::month_start, "日期=时间 => 文本");
        reg("月末", super::time::month_end, "日期=时间 => 文本");
        reg("相对时间", super::time::relative_time, "时间=时间 => 文本");
    });

    with_scope(Scope::new(BuiltinCategory::System), || {
        // ---- 租户（security::tenant） ----
        reg("设置租户", crate::security::tenant::builtin_set, "名字=任意 => 文本");
        reg("当前租户", crate::security::tenant::builtin_current, "=> 文本");
        reg("租户目录", crate::security::tenant::builtin_dir, "=> 文本");
        reg("清除租户", crate::security::tenant::builtin_clear, None);
        reg("租户密钥", crate::security::tenant::builtin_key, "相对路径=任意 => 文本");
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), || {
        // ---- 系统 ----
        reg("库已加载", super::sys::library_loaded, "库名=文本 => 布尔");
        reg("库已启用", super::sys::library_enabled, "库名=文本 => 布尔");
        reg("回收库", super::sys::reclaim_library, "库名=文本 => 布尔");
        reg("SHA256", super::sys::SHA256, "文本=文本 => 文本");
        reg("程序参数", super::sys::program_args, "=> JSON");
        reg("读参数", super::sys::read_params, "名称=文本 => 文本");
        reg("词库信息", super::sys::dic_info, "路径=文本 => JSON");
        reg("函数签名", super::sys::function_signatures, "=> JSON");
        reg("格式化词库", super::sys::format_dic, "源码=文本 => 文本");
        reg("格式化网页词库", super::sys::format_web_dic, "源码=文本 => 文本");
        #[cfg(not(target_arch = "wasm32"))]
        reg("系统状态", super::sys::system_status, "=> JSON");
        #[cfg(target_arch = "wasm32")]
        reg("系统状态", super::sys::system_status_wasm, "=> JSON");
        // ---- 自启动 ----
        reg("设置自启动", super::autostart::set_autostart, "开关=布尔 => 布尔");
        reg("取自启动", super::autostart::get_autostart, "=> 布尔");
        // ---- 后台 ----
        reg("设置后台", super::background::set_background, "开关=布尔 => 布尔");
        reg("取自后台", super::background::get_background, "=> 布尔");
        // ---- 程序信息 ----
        reg("程序信息", super::program_info::program_info, "路径=文本 => JSON");
        // ---- 扩展能力 ----
        reg("捕获输出", super::ext::capture_output, "=> 文本");
        reg("拦截输出", super::ext::intercept_output, "=> 文本");
        reg("延迟", super::ext::app_sleep, "毫秒=文本");
        reg("重启", super::ext::restart_process, None);
        #[cfg(feature = "html")]
        reg("HTML解析", super::ext::html_parse_value, "HTML=任意 ...路径 => JSON|文本");
        #[cfg(feature = "html")]
        reg("HTML文本", super::ext::html_inner_text, "HTML=任意 ...其余");
        reg("HTML编码", super::ext::html_encode, "内容=文本 => 文本");
        reg("HTML解码", super::ext::html_decode, "内容=文本 => 文本");
        #[cfg(feature = "markdown")]
        reg("MD转HTML", super::ext::markdown_to_html, "文本=文本 => 文本");
        // ---- 调试运行 ----
        reg("调试执行", super::debugrun::debug_execute, "路径=文本 触发词=文本? 超时秒=文本? 文档沙箱=布尔? 内联=布尔? 源码=文本? 变量JSON=任意? => JSON");
        reg("测试词库", super::debugrun::test_lexicon, "路径=文本 过滤词=文本? 超时秒=文本? => JSON");
        reg("词库规则检查", super::debugrun::check_lexicon_rules, "路径=文本 源码=文本? 严格=布尔? => JSON");
        reg("预编译检查", super::debugrun::precompile_check, "路径=文本 源码=文本? 严格=布尔? => JSON");
        // ---- 调试会话 ----
        reg("调试会话", super::debug_session::debug_session, "命令=文本 => JSON");
    });

    // ========================================================================
    // 类（Class）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Class), || {
        super::type_methods::install();
    });

    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Class).desktop(), || {
        super::classes::register();
    });

    super::publish_catalog_metadata();
}
