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
        reg("全局变量", 2, false, super::var::全局变量);
        reg("存在变量", 2, false, super::var::存在变量);
        reg("变量文本", 1, false, super::var::变量文本);
        reg("临时写", 3, false, super::var::临时写);
        reg("临时读", 2, false, super::var::临时读);
        // ---- 流程 ----
        reg("判断", 1, true, super::flow::判断);
        reg("判断空值", 1, false, super::flow::判断空值);
        reg("判断值", 1, false, super::flow::判断值);
        reg("是空", 1, false, super::flow::是空);
        reg("是空文本", 1, false, super::flow::是空文本);
        reg("匹配整数", 1, false, super::flow::匹配整数);
        reg("匹配数字", 1, false, super::flow::匹配数字);
        reg("STOP", 0, false, super::flow::STOP);
        reg("报错", 1, true, super::flow::报错);
        reg("抛出", 3, false, super::flow::抛出);
        reg("错误链", 1, false, super::flow::错误链);
        reg("成功", 1, true, super::flow::成功);
        reg("失败", 3, true, super::flow::失败);
        reg("跳行", 1, false, super::flow::跳行);
        reg("回调", 1, true, super::flow::回调);
        reg("重定向触发词", 1, false, super::flow::重定向触发词);
        reg("继续执行", 0, false, super::flow::继续执行);
        // ---- 类型 ----
        reg("类型检查", 2, false, super::types::类型检查);
        // ---- 流式 ----
        reg("流式映射", 3, false, super::stream::stream_map);
        reg("流式过滤", 3, false, super::stream::stream_filter);
        reg("流式取前N", 3, false, super::stream::stream_take);
        reg("流式归约", 4, false, super::stream::stream_reduce);
        // ---- 集合 ----
        reg("最大N个", 2, false, super::collections::最大N个);
        reg("最小N个", 2, false, super::collections::最小N个);
        reg("二分查找", 2, false, super::collections::二分查找);
        reg("有序插入", 2, false, super::collections::有序插入);
        reg("队列创建", 0, false, super::collections::queue_new);
        reg("入队", 2, false, super::collections::queue_push);
        reg("出队", 1, false, super::collections::queue_pop);
        reg("堆创建", 0, false, super::collections::heap_new);
        reg("堆压入", 2, false, super::collections::heap_push);
        reg("堆弹出", 1, false, super::collections::heap_pop);
        super::misc::setup();
        // ---- 杂项 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("外部词库", 1, false, super::misc::外部词库);
        reg("工作目录", 0, false, super::misc::工作目录);
        reg("程序目录", 0, false, super::misc::程序目录);
        reg("程序文件", 0, false, super::misc::程序文件);
        #[cfg(not(target_arch = "wasm32"))]
        reg("添加定时任务", 6, false, super::misc::添加定时任务);
        #[cfg(not(target_arch = "wasm32"))]
        reg("删除定时任务", 1, false, super::misc::删除定时任务);
        #[cfg(not(target_arch = "wasm32"))]
        reg("定时任务列表", 0, false, super::misc::定时任务列表);
        // ---- 同步 ----
        reg("创建锁", 0, false, super::sync::create_lock);
        reg("创建原子", 1, false, super::sync::create_atomic);
        reg("创建限流器", 2, false, super::sync::create_limiter);
        // ---- 扩展 ----
        #[cfg(all(feature = "pinyin", not(target_arch = "wasm32")))]
        reg("中文转拼音", 1, false, super::extra::中文转拼音);
        reg("哈基米加密", 2, false, super::extra::哈基米加密);
        reg("哈基米解密", 2, false, super::extra::哈基米解密);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Core).desktop(), || {
        // ---- 枚举 ----
        reg("枚举", 3, true, super::enums::construct);
    });

    // ========================================================================
    // 文本（Text）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Text), || {
        // ---- 字符串 ----
        reg("文本长度", 1, false, super::string::文本长度);
        reg("长度", 1, false, super::string::长度);
        reg("去除左右", 2, false, super::string::去除左右);
        reg("去除左", 2, false, super::string::去除左);
        reg("去除右", 2, false, super::string::去除右);
        reg("字符拼接", 2, false, super::string::字符拼接);
        reg("查找字", 2, false, super::string::查找字);
        reg("取中间", 3, false, super::string::取中间);
        reg("首末之间", 3, false, super::string::首末之间);
        reg("截取", 3, false, super::string::截取);
        reg("取前字符", 2, false, super::string::取前字符);
        reg("取后字符", 2, false, super::string::取后字符);
        reg("截取前", 2, false, super::string::截取前);
        reg("截取后", 2, false, super::string::截取后);
        reg("替换", 4, false, super::string::替换);
        reg("分割", 3, false, super::string::分割);
        reg("分割匹配", 3, false, super::string::分割匹配);
        reg("字符切片", 1, false, super::string::字符切片);
        reg("大写字母", 1, false, super::string::大写字母);
        reg("小写字母", 1, false, super::string::小写字母);
        reg("数字格式化", 3, false, super::string::数字格式化);
        reg("数字转中文", 1, false, super::string::数字转中文);
        reg("数字转中文单位", 1, false, super::string::数字转中文单位);
        // ---- 正则 ----
        reg("正则", 2, false, super::regexp::正则);
        reg("正则全部", 2, false, super::regexp::正则全部);
        reg("正则转义", 1, false, super::regexp::正则转义);
        reg("正则匹配", 2, false, super::regexp::正则匹配);
        reg("正则替换", 4, false, super::regexp::正则替换);
        reg("正则命名", 2, false, super::regexp::正则命名);
        // ---- 时区文本 ----
        reg("时区转换", 4, false, super::tztext::zone_convert);
        reg("当前时区", 0, false, super::tztext::current_zone);
        reg("时区列表", 0, false, super::tztext::zone_list);
        reg("文本差异", 3, false, super::tztext::text_diff);
        reg("解析命令行", 2, false, super::tztext::parse_cli);
    });

    // ========================================================================
    // 数学（Math）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 数学 ----
        reg("计算", 2, true, super::math::计算);
        reg("四舍五入", 3, false, super::math::四舍五入);
        reg("设置数值精度", 2, false, super::math::设置数值精度);
        reg("数值精度", 0, false, super::math::数值精度);
        reg("绝对值", 1, false, super::math::绝对值);
        reg("abs", 1, false, super::math::abs);
        reg("平方根", 1, false, super::math::平方根);
        reg("sqrt", 1, false, super::math::sqrt);
        reg("幂运算", 2, false, super::math::幂运算);
        reg("pow", 2, false, super::math::pow);
        reg("向上取整", 1, false, super::math::向上取整);
        reg("ceil", 1, false, super::math::ceil);
        reg("向下取整", 1, false, super::math::向下取整);
        reg("floor", 1, false, super::math::floor);
        reg("正弦", 1, false, super::math::正弦);
        reg("sin", 1, false, super::math::sin);
        reg("余弦", 1, false, super::math::余弦);
        reg("cos", 1, false, super::math::cos);
        reg("正切", 1, false, super::math::正切);
        reg("tan", 1, false, super::math::tan);
        reg("反正弦", 1, false, super::math::反正弦);
        reg("asin", 1, false, super::math::asin);
        reg("反余弦", 1, false, super::math::反余弦);
        reg("acos", 1, false, super::math::acos);
        reg("反正切", 1, false, super::math::反正切);
        reg("atan", 1, false, super::math::atan);
        reg("反正切2", 2, false, super::math::反正切2);
        reg("atan2", 2, false, super::math::atan2);
        reg("指数", 1, false, super::math::指数);
        reg("exp", 1, false, super::math::exp);
        reg("自然对数", 1, false, super::math::自然对数);
        reg("log", 1, false, super::math::log);
        reg("ln", 1, false, super::math::ln);
        reg("常用对数", 1, false, super::math::常用对数);
        reg("log10", 1, false, super::math::log10);
        reg("二进制对数", 1, false, super::math::二进制对数);
        reg("log2", 1, false, super::math::log2);
        reg("立方根", 1, false, super::math::立方根);
        reg("cbrt", 1, false, super::math::cbrt);
        reg("角度转弧度", 1, false, super::math::角度转弧度);
        reg("deg2rad", 1, false, super::math::deg2rad);
        reg("弧度转角度", 1, false, super::math::弧度转角度);
        reg("rad2deg", 1, false, super::math::rad2deg);
        reg("百分度转弧度", 1, false, super::math::百分度转弧度);
        reg("gon2rad", 1, false, super::math::gon2rad);
        reg("弧度转百分度", 1, false, super::math::弧度转百分度);
        reg("rad2gon", 1, false, super::math::rad2gon);
        reg("密位转弧度", 1, false, super::math::密位转弧度);
        reg("mil2rad", 1, false, super::math::mil2rad);
        reg("弧度转密位", 1, false, super::math::弧度转密位);
        reg("rad2mil", 1, false, super::math::rad2mil);
        reg("正弦度", 1, false, super::math::正弦度);
        reg("SinDeg", 1, false, super::math::SinDeg);
        reg("余弦度", 1, false, super::math::余弦度);
        reg("CosDeg", 1, false, super::math::CosDeg);
        reg("正切度", 1, false, super::math::正切度);
        reg("TanDeg", 1, false, super::math::TanDeg);
        reg("正弦百分度", 1, false, super::math::正弦百分度);
        reg("SinGon", 1, false, super::math::SinGon);
        reg("余弦百分度", 1, false, super::math::余弦百分度);
        reg("CosGon", 1, false, super::math::CosGon);
        reg("正切百分度", 1, false, super::math::正切百分度);
        reg("TanGon", 1, false, super::math::TanGon);
        reg("正弦密位", 1, false, super::math::正弦密位);
        reg("SinMil", 1, false, super::math::SinMil);
        reg("余弦密位", 1, false, super::math::余弦密位);
        reg("CosMil", 1, false, super::math::CosMil);
        reg("正切密位", 1, false, super::math::正切密位);
        reg("TanMil", 1, false, super::math::TanMil);
        reg("求和", 1, true, super::math::求和);
        reg("sum", 1, true, super::math::sum);
        reg("计数", 1, true, super::math::计数);
        reg("count", 1, true, super::math::count);
        reg("平均值", 1, true, super::math::平均值);
        reg("mean", 1, true, super::math::mean);
        reg("中位数", 1, true, super::math::中位数);
        reg("median", 1, true, super::math::median);
        reg("方差", 1, true, super::math::方差);
        reg("variance", 1, true, super::math::variance);
        reg("标准差", 1, true, super::math::标准差);
        reg("stddev", 1, true, super::math::stddev);
        reg("净现值", 2, true, super::math::净现值);
        reg("NPV", 2, true, super::math::NPV);
        reg("内部收益率", 1, true, super::math::内部收益率);
        reg("IRR", 1, true, super::math::IRR);
        reg("复数加", 4, false, super::math::复数加);
        reg("复数减", 4, false, super::math::复数减);
        reg("复数乘", 4, false, super::math::复数乘);
        reg("复数除", 4, false, super::math::复数除);
        reg("复数模", 2, false, super::math::复数模);
        reg("复数共轭", 2, false, super::math::复数共轭);
        reg("矩阵加", 2, false, super::math::矩阵加);
        reg("矩阵减", 2, false, super::math::矩阵减);
        reg("矩阵乘", 2, false, super::math::矩阵乘);
        reg("矩阵转置", 1, false, super::math::矩阵转置);
        reg("矩阵行列式", 1, false, super::math::矩阵行列式);
        reg("矩阵逆", 1, false, super::math::矩阵逆);
    });
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 数组创建 ----
        reg("数组", 1, false, super::array::create::数组);
        reg("数组解析", 1, false, super::array::create::数组解析);
        reg("数组全零", 0, true, super::array::create::数组全零);
        reg("数组全一", 0, true, super::array::create::数组全一);
        reg("数组填充", 1, true, super::array::create::数组填充);
        reg("数组等差", 3, false, super::array::create::数组等差);
        reg("数组等分", 3, false, super::array::create::数组等分);
        reg("数组单位阵", 2, false, super::array::create::数组单位阵);
        reg("数组对角", 1, false, super::array::create::数组对角);
        reg("数组形状", 1, false, super::array::create::数组形状);
        reg("数组维度", 1, false, super::array::create::数组维度);
        reg("数组元素数", 1, false, super::array::create::数组元素数);
        reg("数组变形", 1, true, super::array::create::数组变形);
        reg("数组展平", 1, false, super::array::create::数组展平);
        reg("数组转置", 1, true, super::array::create::数组转置);
        reg("数组拼接", 1, true, super::array::create::数组拼接);
        reg("数组按轴拼接", 2, true, super::array::create::数组按轴拼接);
        reg("数组堆叠", 1, true, super::array::create::数组堆叠);
        reg("数组拆分", 3, false, super::array::create::数组拆分);
        reg("数组重复", 3, false, super::array::create::数组重复);
        reg("数组追加", 2, false, super::array::create::数组追加);
        reg("数组删除", 3, false, super::array::create::数组删除);
        reg("数组取", 1, true, super::array::create::数组取);
        reg("数组切片", 4, false, super::array::create::数组切片);
        reg("数组反转", 2, false, super::array::create::数组反转);
        reg("数组掩码", 2, false, super::array::create::数组掩码);
        reg("数组条件选择", 3, false, super::array::create::数组条件选择);
        reg("数组非零", 1, false, super::array::create::数组非零);
        reg("数组查找", 2, false, super::array::create::数组查找);
        reg("数组排序", 3, false, super::array::create::数组排序);
        reg("数组排序索引", 3, false, super::array::create::数组排序索引);
        reg("数组唯一值", 1, false, super::array::create::数组唯一值);
        reg("数组去重", 1, false, super::array::create::数组去重);
        reg("数组文本", 2, false, super::array::create::数组文本);
        // ---- 数组运算 ----
        reg("数组加", 2, false, super::array::ops::数组加);
        reg("数组减", 2, false, super::array::ops::数组减);
        reg("数组乘", 2, false, super::array::ops::数组乘);
        reg("数组除", 2, false, super::array::ops::数组除);
        reg("数组整除", 2, false, super::array::ops::数组整除);
        reg("数组取余", 2, false, super::array::ops::数组取余);
        reg("数组幂", 2, false, super::array::ops::数组幂);
        reg("数组取负", 1, false, super::array::ops::数组取负);
        reg("数组绝对值", 1, false, super::array::ops::数组绝对值);
        reg("数组平方根", 1, false, super::array::ops::数组平方根);
        reg("数组平方", 1, false, super::array::ops::数组平方);
        reg("数组指数", 1, false, super::array::ops::数组指数);
        reg("数组自然对数", 1, false, super::array::ops::数组自然对数);
        reg("数组对数", 2, false, super::array::ops::数组对数);
        reg("数组正弦", 1, false, super::array::ops::数组正弦);
        reg("数组余弦", 1, false, super::array::ops::数组余弦);
        reg("数组正切", 1, false, super::array::ops::数组正切);
        reg("数组反正弦", 1, false, super::array::ops::数组反正弦);
        reg("数组反余弦", 1, false, super::array::ops::数组反余弦);
        reg("数组反正切", 1, false, super::array::ops::数组反正切);
        reg("数组双曲正弦", 1, false, super::array::ops::数组双曲正弦);
        reg("数组双曲余弦", 1, false, super::array::ops::数组双曲余弦);
        reg("数组双曲正切", 1, false, super::array::ops::数组双曲正切);
        reg("数组向下取整", 1, false, super::array::ops::数组向下取整);
        reg("数组向上取整", 1, false, super::array::ops::数组向上取整);
        reg("数组四舍五入", 1, false, super::array::ops::数组四舍五入);
        reg("数组取整", 1, false, super::array::ops::数组取整);
        reg("数组符号", 1, false, super::array::ops::数组符号);
        reg("数组裁剪", 3, false, super::array::ops::数组裁剪);
        reg("数组大于", 2, false, super::array::ops::数组大于);
        reg("数组小于", 2, false, super::array::ops::数组小于);
        reg("数组大于等于", 2, false, super::array::ops::数组大于等于);
        reg("数组小于等于", 2, false, super::array::ops::数组小于等于);
        reg("数组等于", 2, false, super::array::ops::数组等于);
        reg("数组不等于", 2, false, super::array::ops::数组不等于);
        reg("数组近似相等", 4, false, super::array::ops::数组近似相等);
        reg("数组逻辑与", 2, false, super::array::ops::数组逻辑与);
        reg("数组逻辑或", 2, false, super::array::ops::数组逻辑或);
        reg("数组逻辑异或", 2, false, super::array::ops::数组逻辑异或);
        reg("数组逻辑非", 1, false, super::array::ops::数组逻辑非);
        reg(
            "数组逐元素最大",
            2,
            false,
            super::array::ops::数组逐元素最大,
        );
        reg(
            "数组逐元素最小",
            2,
            false,
            super::array::ops::数组逐元素最小,
        );
        reg("数组求和", 2, false, super::array::ops::数组求和);
        reg("数组乘积", 2, false, super::array::ops::数组乘积);
        reg("数组平均值", 2, false, super::array::ops::数组平均值);
        reg("数组最大值", 2, false, super::array::ops::数组最大值);
        reg("数组最小值", 2, false, super::array::ops::数组最小值);
        reg(
            "数组最大值下标",
            2,
            false,
            super::array::ops::数组最大值下标,
        );
        reg(
            "数组最小值下标",
            2,
            false,
            super::array::ops::数组最小值下标,
        );
        reg("数组极差", 2, false, super::array::ops::数组极差);
        reg("数组全部", 2, false, super::array::ops::数组全部);
        reg("数组任意", 2, false, super::array::ops::数组任意);
        reg("数组累计和", 2, false, super::array::ops::数组累计和);
        reg("数组累计乘积", 2, false, super::array::ops::数组累计乘积);
        reg("数组范数", 3, false, super::array::ops::数组范数);
        // ---- 数组统计 ----
        reg("数组中位数", 2, false, super::array::stats::数组中位数);
        reg("数组分位数", 3, false, super::array::stats::数组分位数);
        reg("数组方差", 3, false, super::array::stats::数组方差);
        reg("数组标准差", 3, false, super::array::stats::数组标准差);
        reg("数组协方差", 2, false, super::array::stats::数组协方差);
        reg("数组相关系数", 1, false, super::array::stats::数组相关系数);
        reg("数组直方图", 4, false, super::array::stats::数组直方图);
        reg("数组随机", 0, true, super::array::stats::数组随机);
        reg("数组随机均匀", 2, true, super::array::stats::数组随机均匀);
        reg("数组随机正态", 2, true, super::array::stats::数组随机正态);
        reg("数组随机整数", 2, true, super::array::stats::数组随机整数);
        reg("数组随机选择", 3, false, super::array::stats::数组随机选择);
        reg("数组打乱", 1, false, super::array::stats::数组打乱);
        // ---- 线性代数 ----
        reg("数组点积", 2, false, super::array::linalg::数组点积);
        reg("数组矩阵乘", 2, false, super::array::linalg::数组矩阵乘);
        reg("数组外积", 2, false, super::array::linalg::数组外积);
        reg("数组行列式", 1, false, super::array::linalg::数组行列式);
        reg("数组逆矩阵", 1, false, super::array::linalg::数组逆矩阵);
        reg("数组解方程", 2, false, super::array::linalg::数组解方程);
        reg("数组最小二乘", 2, false, super::array::linalg::数组最小二乘);
        reg("数组迹", 1, false, super::array::linalg::数组迹);
        reg("数组特征值", 1, false, super::array::linalg::数组特征值);
        reg("数组特征分解", 1, false, super::array::linalg::数组特征分解);
        reg("数组秩", 1, false, super::array::linalg::数组秩);
        // ---- 高阶函数 ----
        reg("数组映射", 2, false, super::array::hof::map);
        reg("数组过滤", 2, false, super::array::hof::filter);
        reg("数组归约", 3, false, super::array::hof::reduce);
        reg("数组排序By", 3, false, super::array::hof::sort_by);
        reg("数组排序键", 3, false, super::array::hof::sort_by_key);
    });
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 随机 ----
        reg("设置随机种子", 1, false, super::rand::rand_seed);
        reg("随机种子", 1, false, super::rand::rand_seed);
        reg("seed", 1, false, super::rand::rand_seed);
        reg("随机小数", 2, false, super::rand::rand_float);
        reg("randfloat", 2, false, super::rand::rand_float);
        reg("正态分布", 2, false, super::rand::rand_normal);
        reg("normal", 2, false, super::rand::rand_normal);
        reg("指数分布", 1, false, super::rand::rand_exp_dist);
        reg("expdist", 1, false, super::rand::rand_exp_dist);
        reg("随机文本", 2, false, super::rand::rand_string);
        reg("随机数", 2, false, super::rand::do_rand_num);
        reg("随机大小字母", 1, false, super::rand::随机大小字母);
        reg("随机大写字母", 1, false, super::rand::随机大写字母);
        reg("随机小写字母", 1, false, super::rand::随机小写字母);
        reg("随机大小字母数字", 1, false, super::rand::随机大小字母数字);
        reg("随机小写字母数字", 1, false, super::rand::随机小写字母数字);
        reg("随机大写字母数字", 1, false, super::rand::随机大写字母数字);
        reg("随机数字", 1, false, super::rand::随机数字);
    });

    // ========================================================================
    // 编解码（Codec）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Codec), || {
        // ---- 编码 ----
        reg("编码", 2, false, super::encode::编码);
        reg("解码", 2, false, super::encode::解码);
        reg("MD5编码", 1, false, super::encode::MD5编码);
        reg("B64编码", 1, false, super::encode::B64编码);
        reg("B64解码", 1, false, super::encode::B64解码);
        reg("URL编码", 1, false, super::encode::URL编码);
        reg("URL解码", 1, false, super::encode::URL解码);
        reg("URL链接编码", 1, false, super::encode::URL链接编码);
        reg("URL规范编码", 1, false, super::encode::URL规范编码);
        reg("URL链接解码", 1, false, super::encode::URL链接解码);
        reg("sha256", 1, false, super::encode::sha256);
        reg("sha512", 1, false, super::encode::sha512);
        reg("SHA512", 1, false, super::encode::SHA512);
        reg("字节转文本", 1, false, super::encode::字节转文本);
        reg("文本转字节", 1, false, super::encode::文本转字节);
        reg("是文本字节", 1, false, super::encode::是文本字节);
        reg("字节截取", 3, false, super::encode::字节截取);
        reg("sha1", 1, false, super::encode::sha1);
        reg("HMAC_SHA1", 2, false, super::encode::HMAC_SHA1);
        reg("HMAC_SHA256", 2, false, super::encode::HMAC_SHA256);
        reg("HMAC_SHA512", 2, false, super::encode::HMAC_SHA512);
        reg("PBKDF2", 5, false, super::encode::PBKDF2);
        reg("整数转字节", 2, false, super::encode::整数转字节);
        reg("整数转字节大端", 2, false, super::encode::整数转字节大端);
        reg("字节长度", 1, false, super::encode::字节长度);
        reg("字节转整数", 4, false, super::encode::字节转整数);
        reg("字节拼接", 2, true, super::encode::字节拼接);
        reg("重复字节", 2, false, super::encode::重复字节);
        reg("浮点转字节", 2, false, super::encode::浮点转字节);
        reg("字节转浮点", 3, false, super::encode::字节转浮点);
        reg("MD转义", 1, false, super::encode::MD转义);
        reg("MIME类型", 1, false, super::encode::MIME类型);
        reg("加密词库", 1, false, super::encode::加密词库);
        // ---- 加密 ----
        reg("AES_CBC加密", 3, false, super::crypto::AES_CBC加密);
        reg("AES_CBC解密", 3, false, super::crypto::AES_CBC解密);
        reg("AES_CBC解密原始", 3, false, super::crypto::AES_CBC解密原始);
        reg("AES_CBC加密原始", 3, false, super::crypto::AES_CBC加密原始);
        reg("AES_ECB加密原始", 2, false, super::crypto::AES_ECB加密原始);
        reg("AES_ECB解密原始", 2, false, super::crypto::AES_ECB解密原始);
        reg("AES_GCM加密", 2, false, super::crypto::AES_GCM加密);
        reg("AES_GCM解密", 2, false, super::crypto::AES_GCM解密);
        reg(
            "ChaCha20_Poly1305加密",
            2,
            false,
            super::crypto::ChaCha20_Poly1305加密,
        );
        reg(
            "ChaCha20_Poly1305解密",
            2,
            false,
            super::crypto::ChaCha20_Poly1305解密,
        );
        reg("AES_CTR加密", 3, false, super::crypto::AES_CTR加密);
        reg("AES_CTR解密", 3, false, super::crypto::AES_CTR解密);
        reg("RSA生成密钥", 1, false, super::crypto::RSA生成密钥);
        reg("RSA加密", 2, false, super::crypto::RSA加密);
        reg("RSA解密", 2, false, super::crypto::RSA解密);
        reg("Ed25519种子大小", 0, false, super::crypto::Ed25519种子大小);
        reg("Ed25519生成密钥", 0, false, super::crypto::Ed25519生成密钥);
        reg(
            "Ed25519从种子生成密钥",
            1,
            false,
            super::crypto::Ed25519从种子生成密钥,
        );
        reg("Ed25519签名", 2, false, super::crypto::Ed25519签名);
        reg("Ed25519验证签名", 3, false, super::crypto::Ed25519验证签名);
        reg(
            "Ed25519公钥转换为Curve25519",
            1,
            false,
            super::crypto::Ed25519公钥转换为Curve25519,
        );
        reg(
            "Ed25519私钥转换为Curve25519",
            1,
            false,
            super::crypto::Ed25519私钥转换为Curve25519,
        );
        reg(
            "Ed25519从Curve25519生成密钥",
            2,
            false,
            super::crypto::Ed25519从Curve25519生成密钥,
        );
        // ---- 鉴权 ----
        reg("令牌签发", 4, false, super::auth::token_sign);
        reg("令牌校验", 3, false, super::auth::token_verify);
        reg("令牌载荷", 1, false, super::auth::token_payload);
        reg("动态口令", 4, false, super::auth::totp_code);
        reg("动态口令校验", 5, false, super::auth::totp_verify);
        reg("密码哈希", 1, false, super::auth::password_hash);
        reg("密码校验", 2, false, super::auth::password_verify);
        reg("随机令牌", 1, false, super::auth::random_token);
        reg("随机字节", 1, false, super::auth::random_bytes);
        reg("随机整数", 2, false, super::auth::random_int);
    });

    // ========================================================================
    // 文件（Io）
    // ========================================================================
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Io).desktop(), || {
        // ---- 压缩归档 ----
        reg("压缩包列表", 1, false, super::archive::list);
    });
    with_scope(Scope::new(BuiltinCategory::Io), || {
        super::file::setup();
        // ---- 文件 ----
        reg("读", 3, false, super::file::读);
        reg_void("写", 3, false, super::file::写);
        reg("读写", 3, false, super::file::读写);
        reg_void("写文件", 2, false, super::file::写文件);
        reg_void("追加写文件", 2, false, super::file::追加写文件);
        reg("读文件", 2, false, super::file::读文件);
        reg("读字节", 1, false, super::file::读字节);
        reg("读文件范围", 3, false, super::file::读文件范围);
        reg("读文件_随机一行", 2, false, super::file::读文件_随机一行);
        reg("读文件_行数", 2, false, super::file::读文件_行数);
        reg("读文件行", 4, false, super::file::读文件行);
        reg("读文件MD5", 1, false, super::file::读文件MD5);
        reg("读文件SHA256", 1, false, super::file::读文件SHA256);
        reg("读文件SHA512", 1, false, super::file::读文件SHA512);
        reg("文件后缀", 1, false, super::file::文件后缀);
        reg("存在文件", 1, false, super::file::存在文件);
        reg("存在文件夹", 1, false, super::file::存在文件夹);
        reg("存在文件或文件夹", 1, false, super::file::存在文件或文件夹);
        reg_void("设置工作目录", 1, false, super::file::设置工作目录);
        reg_void("创建文件夹", 1, false, super::file::创建文件夹);
        reg_void("删除文件", 1, false, super::file::删除文件);
        reg_void("删除文件夹", 1, false, super::file::删除文件夹);
        reg("文件夹列表", 1, false, super::file::文件夹列表);
        reg("目录条目", 1, false, super::file::目录条目);
        reg_void("B64写文件", 3, false, super::file::B64写文件);
        reg_void("追加文件", 2, false, super::file::追加文件);
        reg("文件名", 1, false, super::file::文件名);
        reg("搜索文件", 4, false, super::file::搜索文件);
        reg("文件列表", 1, false, super::file::文件列表);
        reg("随机文件名", 1, false, super::file::随机文件名);
        reg("随机文件夹名", 1, false, super::file::随机文件夹名);
        reg("文件夹大小", 1, false, super::file::文件夹大小);
        reg("文件大小", 1, false, super::file::文件大小);
        reg("重命名", 2, false, super::file::重命名);
        reg("复制粘贴", 2, false, super::file::复制粘贴);
        #[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
        reg("下载文件", 4, false, super::file::下载文件);
        reg("文件属性", 1, false, super::file::文件属性);
        reg("设置文件属性", 2, false, super::file::设置文件属性);
        reg_void("追加字节", 2, false, super::file::追加字节);
        #[cfg(not(target_arch = "wasm32"))]
        reg("创建临时目录", 1, false, super::file::创建临时目录);
        #[cfg(not(target_arch = "wasm32"))]
        reg("临时写文件", 2, false, super::file::临时写文件);
        #[cfg(not(target_arch = "wasm32"))]
        reg("清理临时目录", 1, false, super::file::清理临时目录);
        #[cfg(not(target_arch = "wasm32"))]
        reg("加文件锁", 3, false, super::file::加文件锁);
        #[cfg(not(target_arch = "wasm32"))]
        reg("释放文件锁", 1, false, super::file::释放文件锁);
        #[cfg(not(target_arch = "wasm32"))]
        reg("打开文件", 2, false, super::file::file_object::open_func);
        // ---- 路径 ----
        reg("路径合并", 1, true, super::path::join);
        reg("绝对路径", 1, false, super::path::absolute);
        reg("父路径", 2, false, super::path::parent);
        reg("路径规范", 1, false, super::path::canonical);
        reg("相对路径", 2, false, super::path::relative);
        reg("路径后缀", 1, false, super::path::extension);
        reg("路径文件名", 1, false, super::path::file_name);
        reg("路径目录", 1, false, super::path::directory);
        super::zip::setup();
        // ---- 压缩 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("备份服务器", 0, false, super::zip::backup_server);
        reg("打开压缩文件", 1, true, super::zip::open_zip_file);
    });
    #[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Io).desktop().feature("notify"),
        || {
            // ---- 目录监视 ----
            reg("监视目录", 5, false, super::watch::start_watch);
        },
    );

    // ========================================================================
    // 网络（Net）
    // ========================================================================
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Net).desktop(), || {
        // ---- HTTP 服务 ----
        reg("设置头部", 2, false, super::http::设置头部);
        reg_void("设置cookie", 7, false, super::http::set_cookie);
        reg("响应状态", 1, false, super::http::响应状态);
        reg("get", 2, false, super::http::get);
        reg("post", 2, false, super::http::post);
        reg("输出片段", 1, false, super::http::输出片段);
        reg("输出文件", 1, false, super::http::输出文件);
        reg("输出静态", 2, false, super::http::输出静态);
        reg("执行词库函数", 2, true, super::http::执行词库函数);
        reg("执行网页词库文件", 1, false, super::http::执行网页词库文件);
        reg("执行网页词库", 1, false, super::http::执行网页词库);
        reg("执行PHP网页词库", 1, false, super::http::执行PHP网页词库);
        reg(
            "执行PHP网页词库文件",
            1,
            false,
            super::http::执行PHP网页词库文件,
        );
        reg("编译词库", 1, false, super::http::编译词库);
        reg("创建执行", 2, false, super::http::创建执行);
        // ---- 套接字 ----
        reg("创建TCP服务", 1, false, super::socket::创建TCP服务);
        reg("创建TCP连接", 2, false, super::socket::创建TCP连接);
        reg("创建TLS连接", 4, true, super::socket::创建TLS连接);
        // ---- 邮件 ----
        reg("创建邮件", 5, false, super::mail::email_create);
        // ---- 服务器 ----
        reg("创建服务器", 1, false, super::server::创建服务器);
        reg("创建WS", 4, false, super::server::创建WS);
        reg("终止服务器", 1, false, super::server::终止服务器);
        reg("WS连接", 4, false, super::server::ws_connect);
        reg("WS广播", 2, false, super::server::WS广播);
        reg("注册路由", 5, false, super::server::注册路由);
        reg("取消路由", 2, false, super::server::取消路由);
        // ---- 会话 ----
        reg("设置会话", 3, false, super::session::save_session);
        reg("轮换会话", 3, false, super::session::save_session);
        reg("读取会话", 1, false, super::session::read_session);
        reg("删除会话", 1, false, super::session::delete_session);
        reg("CSRF令牌", 0, false, super::session::csrf_token);
        reg("CSRF校验", 1, false, super::session::csrf_check);
        reg("CSRF校验请求", 0, false, super::session::csrf_check_request);
        reg("cookie", 2, false, super::session::read_cookie);
        reg("登录检查", 3, false, super::session::login_check);
        reg("登录失败", 2, false, super::session::login_failed);
        reg("登录成功", 1, false, super::session::login_success);
        // ---- 通道 ----
        reg("创建通道", 2, false, super::channel::create_channel);
        reg("选择通道", 1, true, super::channel::select);
        // ---- 机器人 ----
        reg("注册机器人", 4, false, super::bot::注册机器人);
        reg("机器人状态", 6, false, super::bot::机器人状态);
        reg("取机器人状态", 2, false, super::bot::取机器人状态);
        reg("重载机器人", 2, false, super::bot::重载机器人);
        reg("机器人移除", 2, false, super::bot::机器人移除);
    });
    #[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Net)
            .desktop()
            .feature("http-client"),
        || {
            // ---- HTTP 客户端 ----
            reg("访问", 2, false, super::net::access_get);
            reg("访问POST", 3, false, super::net::access_post);
            reg("访问上传", 6, false, super::net::access_upload);
            reg("访问方法", 4, false, super::net::access_method);
            reg("访问转发", 1, false, super::net::request_forward);
            reg("创建访问", 1, false, super::net::new_request);
            reg("腾讯接口", 7, false, super::net::tencent_get_api);
        },
    );
    #[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Net).desktop().feature("dns"),
        || {
            // ---- DNS ----
            reg("解析域名", 2, false, super::dns::dns_resolve);
            reg("域名解析", 2, false, super::dns::dns_resolve);
            reg("DNS解析", 2, false, super::dns::dns_resolve);
        },
    );

    // ========================================================================
    // 数据（Data）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Data), || {
        // ---- 配置 ----
        reg("读配置", 3, false, super::config::读配置);
        reg("读配置文本", 4, false, super::config::读配置文本);
        reg("配置值", 3, false, super::config::配置值);
        reg("配置节", 2, false, super::config::配置节);
        reg_void("删配置节", 2, false, super::config::删配置节);
        reg_void("写配置", 3, false, super::config::写配置);
        reg("校验配置", 2, false, super::config::校验配置);
        reg("配置密钥", 2, false, super::config::配置密钥);
        // ---- JSON ----
        reg("JSON解析", 2, true, super::json::query_json);
        reg("json解析", 2, true, super::json::query_json);
        reg("JSON判断", 1, false, super::json::is_json_fn);
        reg("JSON设置", 3, true, super::json::JSON设置);
        reg("JSON设置文本", 3, true, super::json::JSON设置文本);
        reg("JSON追加", 3, false, super::json::JSON追加);
        reg("JSON追加文本", 3, false, super::json::JSON追加文本);
        reg("JSON删", 2, true, super::json::json_delete);
        reg("JSON删值", 2, true, super::json::json_delete_value);
        reg("JSON存在", 2, false, super::json::json_is_key);
        reg("JSON长度", 1, false, super::json::json_len);
        reg("JSON全部键", 1, false, super::json::json_keys);
        reg("JSON美化", 2, false, super::json::json_pretty_print);
        reg("JSON重名解析", 2, false, super::json::json_query_by_name);
        reg("JSON查找文本", 2, false, super::json::JSON查找文本);
        reg("JSON模糊查找文本", 2, false, super::json::JSON模糊查找文本);
        reg("JSON正则查找文本", 2, false, super::json::JSON正则查找文本);
        reg("JSON拆分", 2, false, super::json::json_split);
        reg("校验JSON", 2, false, super::json::json_validate);
        reg("json校验", 2, false, super::json::json_validate);
        reg("JSON模式", 1, false, super::json::json_schema_of_type);
        reg("json模式", 1, false, super::json::json_schema_of_type);
        // ---- XML ----
        reg("XML解析", 1, false, super::xml::xml_parse);
        reg("XML生成", 1, false, super::xml::xml_generate);
        // ---- TOML ----
        reg("TOML解析", 1, false, super::toml_doc::toml_parse);
        reg("TOML生成", 1, false, super::toml_doc::toml_generate);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Data).desktop(), || {
        super::db::setup();
        // ---- 数据库 ----
        reg("打开数据库", 3, false, super::db::打开数据库);
        // ---- SQLite ----
        #[cfg(feature = "sqlite")]
        reg("打开sqlite", 2, false, super::db::sqlite::打开sqlite);
        #[cfg(feature = "sqlite")]
        reg("读sqlite", 3, false, super::db::sqlite::读sqlite);
        #[cfg(feature = "sqlite")]
        reg("写sqlite", 3, false, super::db::sqlite::写sqlite);
    });

    // ========================================================================
    // 媒体（Media）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Media), || {
        // ---- 二维码 ----
        reg("二维码矩阵", 2, false, super::qr::qr_matrix);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Media).desktop(), || {
        // ---- 音频 ----
        reg("播放声音", 2, false, super::audio::play);
        reg("停止声音", 0, false, super::audio::stop);
    });
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media)
            .desktop()
            .feature("image"),
        || {
            // ---- 图片 ----
            reg("创建画布", 4, false, super::image::创建画布);
            reg("获取画笔颜色", 4, false, super::image::获取画笔颜色);
            reg("写图片", 2, false, super::image::写图片);
            reg("读图片", 2, false, super::image::读图片);
            reg("GIF拆帧", 1, false, super::image::GIF拆帧);
            reg("图片相似度", 2, false, super::image::图片相似度);
            reg("图片最多颜色", 1, false, super::image::图片最多颜色);
            reg("图片平均颜色", 1, false, super::image::图片平均颜色);
        },
    );
    #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media).desktop().feature("ui"),
        || {
            // ---- 窗口组件 ----
            reg("创建窗口", 1, false, super::ui::builder::window_new);
            reg("等待垂直同步", 0, false, super::ui::等待垂直同步);
            reg("屏幕尺寸", 0, false, super::ui::屏幕尺寸);
            reg("屏幕列表", 0, false, super::ui::屏幕列表);
        },
    );

    // ========================================================================
    // 系统（System）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::System), || {
        // ---- 日志 ----
        reg("日志", 2, false, super::log::日志);
        reg("打印", 1, true, super::log::打印);
        reg("控制台日志", 2, false, super::log::控制台日志);
        reg("清空控制台日志", 0, false, super::log::清空控制台日志);
        reg("执行命令", 1, true, super::log::执行命令);
        reg("写日志", 3, false, super::log::写日志);
        reg("日志级别", 0, false, super::log::日志级别);
        reg("设置日志级别", 1, false, super::log::设置日志级别);
        reg("设置日志格式", 1, false, super::log::设置日志格式);
        reg("设置日志文件", 3, false, super::log::设置日志文件);
        reg("关闭日志文件", 0, false, super::log::关闭日志文件);
        reg("开始追踪", 1, false, super::log::开始追踪);
        reg("结束追踪", 0, false, super::log::结束追踪);
        reg("追踪编号", 0, false, super::log::追踪编号);
        reg("开始Span", 1, false, super::log::开始Span);
        reg("结束Span", 0, false, super::log::结束Span);
        // ---- 内存 ----
        reg("内存用量", 0, false, super::memory::内存用量);
        reg("内存上限", 0, false, super::memory::内存上限);
        // ---- 监控 ----
        reg("开启运行监听", 0, false, super::monitor::开启运行监听);
        reg("关闭运行监听", 0, false, super::monitor::关闭运行监听);
        reg("运行监听状态", 0, false, super::monitor::运行监听状态);
        reg("运行监听数据", 0, false, super::monitor::运行监听数据);
        reg("清空运行监听", 0, false, super::monitor::清空运行监听);
        // ---- 信息 ----
        reg("比较最新版本号", 2, false, super::info::比较最新版本号);
        reg("环境变量", 2, false, super::info::环境变量);
        reg("主机", 1, false, super::info::主机);
        // ---- 命令 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("启动进程", 1, true, super::cmd::启动进程);
        #[cfg(not(target_arch = "wasm32"))]
        reg("进程列表", 1, false, super::cmd::进程列表);
        #[cfg(not(target_arch = "wasm32"))]
        reg("进程信息", 1, false, super::cmd::进程信息);
        #[cfg(not(target_arch = "wasm32"))]
        reg("结束进程", 2, false, super::cmd::结束进程);
        reg("创建终端", 1, true, super::cmd::创建终端);
        reg("创建Shell终端", 1, true, super::cmd::创建Shell终端);
        reg("MC终端颜色", 1, false, super::cmd::MC终端颜色);
        reg("输入", 0, false, super::cmd::输入);
        // ---- 时间 ----
        reg("当前时间戳", 0, false, super::time::当前时间戳);
        reg("高精度时间", 0, false, super::time::高精度时间);
        reg("时间戳转时间", 2, false, super::time::timestamp_to_time);
        reg("时间转时间戳", 2, false, super::time::time_to_timestamp);
        reg("时间间隔", 1, false, super::time::time_since);
        reg("当前日期", 0, false, super::time::当前日期);
        reg("当前时间", 0, false, super::time::当前时间);
        reg("时间解析", 2, false, super::time::time_parse);
        reg("时间格式化", 2, false, super::time::time_format);
        reg("时间加减", 4, false, super::time::time_add);
        reg("时间戳加减", 3, false, super::time::time_add_ts);
        reg("时间差", 3, false, super::time::time_diff);
        reg("时间比较", 2, false, super::time::time_cmp);
        reg("工作日加减", 2, false, super::time::workday_add);
        reg("是否周末", 1, false, super::time::is_weekend);
        reg("月初", 1, false, super::time::month_start);
        reg("月末", 1, false, super::time::month_end);
        reg("相对时间", 1, false, super::time::relative_time);
    });

    with_scope(Scope::new(BuiltinCategory::System), || {
        // ---- 租户（security::tenant） ----
        reg("设置租户", 1, false, crate::security::tenant::builtin_set);
        reg(
            "当前租户",
            0,
            false,
            crate::security::tenant::builtin_current,
        );
        reg("租户目录", 0, false, crate::security::tenant::builtin_dir);
        reg("清除租户", 0, false, crate::security::tenant::builtin_clear);
        reg("租户密钥", 1, false, crate::security::tenant::builtin_key);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), || {
        // ---- 系统 ----
        reg("库已加载", 1, false, super::sys::库已加载);
        reg("库已启用", 1, false, super::sys::库已启用);
        reg("回收库", 1, false, super::sys::回收库);
        reg("SHA256", 1, false, super::sys::SHA256);
        reg("程序参数", 0, false, super::sys::程序参数);
        reg("读参数", 1, false, super::sys::读参数);
        reg("词库信息", 1, false, super::sys::词库信息);
        reg("函数签名", 0, false, super::sys::函数签名);
        reg("格式化词库", 1, false, super::sys::格式化词库);
        reg("格式化网页词库", 1, false, super::sys::格式化网页词库);
        #[cfg(not(target_arch = "wasm32"))]
        reg("系统状态", 0, false, super::sys::系统状态);
        #[cfg(target_arch = "wasm32")]
        reg("系统状态", 0, false, super::sys::系统状态_wasm);
        // ---- 自启动 ----
        reg("设置自启动", 1, false, super::autostart::set_autostart);
        reg("取自启动", 0, false, super::autostart::get_autostart);
        // ---- 后台 ----
        reg("设置后台", 1, false, super::background::set_background);
        reg("取自后台", 0, false, super::background::get_background);
        // ---- 程序信息 ----
        reg("程序信息", 1, false, super::program_info::program_info);
        // ---- 扩展能力 ----
        reg("捕获输出", 0, false, super::ext::capture_output);
        reg("拦截输出", 0, false, super::ext::intercept_output);
        reg("延迟", 1, false, super::ext::app_sleep);
        reg("重启", 0, false, super::ext::restart_process);
        #[cfg(feature = "html")]
        reg("HTML解析", 1, true, super::ext::HTML解析);
        #[cfg(feature = "html")]
        reg("HTML文本", 1, true, super::ext::HTML文本);
        reg("HTML编码", 1, false, super::ext::HTML编码);
        reg("HTML解码", 1, false, super::ext::HTML解码);
        #[cfg(feature = "markdown")]
        reg("MD转HTML", 1, false, super::ext::markdown_to_html);
        // ---- 调试运行 ----
        reg("调试执行", 7, false, super::debugrun::调试执行);
        reg("测试词库", 3, false, super::debugrun::测试词库);
        reg("词库规则检查", 3, false, super::debugrun::词库规则检查);
        reg("预编译检查", 3, false, super::debugrun::预编译检查);
        // ---- 调试会话 ----
        reg("调试会话", 1, false, super::debug_session::调试会话);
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
