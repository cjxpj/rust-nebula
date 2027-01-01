//! 内置函数注册表：引擎全部内置函数在此集中注册，按区域注释分段；具体实现位于各领域模块。

use super::{reg, reg_signature, reg_void};
use crate::runtime::registry::{with_scope, BuiltinCategory, Scope};

/// 注册全部内置函数。引擎启动时调用一次。
pub fn register_all() {
    // ========================================================================
    // 核心（Core）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Core), || {
        // ---- 变量 ----
        reg("[函数]全局变量 名称 值", super::var::全局变量);
        reg("[函数]存在变量 名 值", super::var::存在变量);
        reg("[函数]变量文本 名", super::var::变量文本);
        reg("[函数]临时写 键 值 秒", super::var::临时写);
        reg("[函数]临时读 键 默认值", super::var::临时读);
        // ---- 流程 ----
        reg("[函数]判断 甲 ...其余", super::flow::判断);
        reg("[函数]判断空值 值", super::flow::判断空值);
        reg("[函数]判断值 值", super::flow::判断值);
        reg("[函数]是空 甲", super::flow::是空);
        reg("[函数]是空文本 甲", super::flow::是空文本);
        reg("[函数]匹配整数 甲", super::flow::匹配整数);
        reg("[函数]匹配数字 甲", super::flow::匹配数字);
        reg("[函数]STOP", super::flow::STOP);
        reg("[函数]报错 甲 ...其余", super::flow::报错);
        reg("[函数]抛出 甲 乙 丙", super::flow::抛出);
        reg("[函数]错误链 甲", super::flow::错误链);
        reg("[函数]成功 值 ...其余", super::flow::成功);
        reg("[函数]失败 错误对象或 类型 信息 详情 ...其余", super::flow::失败);
        reg("[函数]跳行 甲", super::flow::跳行);
        reg("[函数]回调 甲 ...其余", super::flow::回调);
        reg("[函数]重定向触发词 甲", super::flow::重定向触发词);
        reg("[函数]继续执行", super::flow::继续执行);
        // ---- 流式 ----
        reg("[函数]流式映射 数组 回调 上限", super::stream::stream_map);
        reg("[函数]流式过滤 数组 回调 上限", super::stream::stream_filter);
        reg("[函数]流式取前N 数组 N 回调", super::stream::stream_take);
        reg("[函数]流式归约 数组 初值 回调 上限", super::stream::stream_reduce);
        // ---- 集合 ----
        reg("[函数]最大N个 数组 N", super::collections::最大N个);
        reg("[函数]最小N个 数组 N", super::collections::最小N个);
        reg("[函数]二分查找 数组 目标值", super::collections::二分查找);
        reg("[函数]有序插入 数组 值", super::collections::有序插入);
        reg("[函数]队列创建", super::collections::queue_new);
        reg("[函数]入队 队列 值", super::collections::queue_push);
        reg("[函数]出队 队列", super::collections::queue_pop);
        reg("[函数]堆创建", super::collections::heap_new);
        reg("[函数]堆压入 堆 值", super::collections::heap_push);
        reg("[函数]堆弹出 堆", super::collections::heap_pop);
        super::misc::setup();
        // ---- 杂项 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]外部词库 词库", super::misc::外部词库);
        reg("[函数]工作目录", super::misc::工作目录);
        reg("[函数]程序目录", super::misc::程序目录);
        reg("[函数]程序文件", super::misc::程序文件);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]添加定时任务 时间 触发词 词库路径 一次性 启动触发一次 异步执行", super::misc::添加定时任务);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]删除定时任务 编号", super::misc::删除定时任务);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]定时任务列表", super::misc::定时任务列表);
        // ---- 同步 ----
        reg("[函数]创建锁", super::sync::create_lock);
        reg("[函数]创建原子 初值", super::sync::create_atomic);
        reg("[函数]创建限流器 速率 容量", super::sync::create_limiter);
        // ---- 扩展 ----
        #[cfg(all(feature = "pinyin", not(target_arch = "wasm32")))]
        reg("[函数]中文转拼音 中文文本", super::extra::中文转拼音);
        reg("[函数]哈基米加密 文本 密钥", super::extra::哈基米加密);
        reg("[函数]哈基米解密 文本 密钥", super::extra::哈基米解密);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Core).desktop(), || {
        // ---- 枚举 ----
        reg("[函数]枚举 枚举名 变体 载荷1 ...载荷2", super::enums::construct);
    });

    // ========================================================================
    // 文本（Text）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Text), || {
        // ---- 字符串 ----
        reg("[函数]文本长度 文本", super::string::文本长度);
        reg("[函数]长度 文本", super::string::长度);
        reg("[函数]去除左右 文本 要去除的字符", super::string::去除左右);
        reg("[函数]去除左 文本 要去除的字符", super::string::去除左);
        reg("[函数]去除右 文本 要去除的字符", super::string::去除右);
        reg("[函数]字符拼接 分隔符 文本数组", super::string::字符拼接);
        reg("[函数]查找字 文本 要查找的文本", super::string::查找字);
        reg("[函数]取中间 文本 起点文本 终点文本", super::string::取中间);
        reg("[函数]首末之间 文本 起始标记 结束标记", super::string::首末之间);
        reg("[函数]截取 文本 起始位置 长度", super::string::截取);
        reg("[函数]取前字符 个数 文本", super::string::取前字符);
        reg("[函数]取后字符 个数 文本", super::string::取后字符);
        reg("[函数]截取前 文本 字节数", super::string::截取前);
        reg("[函数]截取后 文本 字节数", super::string::截取后);
        reg("[函数]替换 文本 旧文本 新文本 次数", super::string::替换);
        reg("[函数]分割 分隔符 文本 范围", super::string::分割);
        reg("[函数]分割匹配 分隔符 文本 要匹配的段", super::string::分割匹配);
        reg("[函数]字符切片 文本", super::string::字符切片);
        reg("[函数]大写字母 文本", super::string::大写字母);
        reg("[函数]小写字母 文本", super::string::小写字母);
        reg("[函数]数字格式化 数字 小数位 进制", super::string::数字格式化);
        reg("[函数]数字转中文 数字", super::string::数字转中文);
        reg("[函数]数字转中文单位 数字", super::string::数字转中文单位);
        // ---- 正则 ----
        reg("[函数]正则 正则表达式 文本", super::regexp::正则);
        reg("[函数]正则全部 正则表达式 文本", super::regexp::正则全部);
        reg("[函数]正则转义 文本", super::regexp::正则转义);
        reg("[函数]正则匹配 正则表达式 文本", super::regexp::正则匹配);
        reg("[函数]正则替换 文本 正则表达式 替换文本 甲", super::regexp::正则替换);
        reg("[函数]正则命名 正则表达式 文本", super::regexp::正则命名);
        // ---- 时区文本 ----
        reg("[函数]时区转换 时间戳 源时区 目标时区 格式", super::tztext::zone_convert);
        reg("[函数]当前时区", super::tztext::current_zone);
        reg("[函数]时区列表", super::tztext::zone_list);
        reg("[函数]文本差异 文本1 文本2 比对方式", super::tztext::text_diff);
        reg("[函数]解析命令行 命令行文本 规格", super::tztext::parse_cli);
    });

    // ========================================================================
    // 数学（Math）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 数学 ----
        reg("[函数]计算 参数1 参数2 ...其余", super::math::计算);
        reg("[函数]四舍五入 数字 保留小数位 舍入模式", super::math::四舍五入);
        reg("[函数]设置数值精度 有效数字位数 舍入模式", super::math::设置数值精度);
        reg("[函数]数值精度", super::math::数值精度);
        reg("[函数]绝对值 数值", super::math::绝对值);
        reg("[函数]abs 甲", super::math::abs);
        reg("[函数]平方根 数值", super::math::平方根);
        reg("[函数]sqrt 甲", super::math::sqrt);
        reg("[函数]幂运算 底数 指数", super::math::幂运算);
        reg("[函数]pow 甲 乙", super::math::pow);
        reg("[函数]向上取整 数值", super::math::向上取整);
        reg("[函数]ceil 甲", super::math::ceil);
        reg("[函数]向下取整 数值", super::math::向下取整);
        reg("[函数]floor 甲", super::math::floor);
        reg("[函数]正弦 弧度", super::math::正弦);
        reg("[函数]sin 弧度", super::math::sin);
        reg("[函数]余弦 弧度", super::math::余弦);
        reg("[函数]cos 甲", super::math::cos);
        reg("[函数]正切 弧度", super::math::正切);
        reg("[函数]tan 甲", super::math::tan);
        reg("[函数]反正弦 数值", super::math::反正弦);
        reg("[函数]asin 甲", super::math::asin);
        reg("[函数]反余弦 数值", super::math::反余弦);
        reg("[函数]acos 甲", super::math::acos);
        reg("[函数]反正切 数值", super::math::反正切);
        reg("[函数]atan 甲", super::math::atan);
        reg("[函数]反正切2 y x", super::math::反正切2);
        reg("[函数]atan2 甲 乙", super::math::atan2);
        reg("[函数]指数 数值", super::math::指数);
        reg("[函数]exp 甲", super::math::exp);
        reg("[函数]自然对数 数值", super::math::自然对数);
        reg("[函数]log 甲", super::math::log);
        reg("[函数]ln 甲", super::math::ln);
        reg("[函数]常用对数 数值", super::math::常用对数);
        reg("[函数]log10 甲", super::math::log10);
        reg("[函数]二进制对数 数值", super::math::二进制对数);
        reg("[函数]log2 甲", super::math::log2);
        reg("[函数]立方根 数值", super::math::立方根);
        reg("[函数]cbrt 甲", super::math::cbrt);
        reg("[函数]角度转弧度 角度", super::math::角度转弧度);
        reg("[函数]deg2rad 甲", super::math::deg2rad);
        reg("[函数]弧度转角度 弧度", super::math::弧度转角度);
        reg("[函数]rad2deg 甲", super::math::rad2deg);
        reg("[函数]百分度转弧度 百分度", super::math::百分度转弧度);
        reg("[函数]gon2rad 甲", super::math::gon2rad);
        reg("[函数]弧度转百分度 弧度", super::math::弧度转百分度);
        reg("[函数]rad2gon 甲", super::math::rad2gon);
        reg("[函数]密位转弧度 密位", super::math::密位转弧度);
        reg("[函数]mil2rad 甲", super::math::mil2rad);
        reg("[函数]弧度转密位 弧度", super::math::弧度转密位);
        reg("[函数]rad2mil 甲", super::math::rad2mil);
        reg("[函数]正弦度 角度", super::math::正弦度);
        reg("[函数]SinDeg 甲", super::math::SinDeg);
        reg("[函数]余弦度 角度", super::math::余弦度);
        reg("[函数]CosDeg 甲", super::math::CosDeg);
        reg("[函数]正切度 角度", super::math::正切度);
        reg("[函数]TanDeg 甲", super::math::TanDeg);
        reg("[函数]正弦百分度 百分度", super::math::正弦百分度);
        reg("[函数]SinGon 甲", super::math::SinGon);
        reg("[函数]余弦百分度 百分度", super::math::余弦百分度);
        reg("[函数]CosGon 甲", super::math::CosGon);
        reg("[函数]正切百分度 百分度", super::math::正切百分度);
        reg("[函数]TanGon 甲", super::math::TanGon);
        reg("[函数]正弦密位 密位", super::math::正弦密位);
        reg("[函数]SinMil 甲", super::math::SinMil);
        reg("[函数]余弦密位 密位", super::math::余弦密位);
        reg("[函数]CosMil 甲", super::math::CosMil);
        reg("[函数]正切密位 密位", super::math::正切密位);
        reg("[函数]TanMil 甲", super::math::TanMil);
        reg("[函数]求和 数值或数值数组 ...其余", super::math::求和);
        reg("[函数]sum 甲 ...其余", super::math::sum);
        reg("[函数]计数 数值或数值数组 ...其余", super::math::计数);
        reg("[函数]count 甲 ...其余", super::math::count);
        reg("[函数]平均值 数值或数值数组 ...其余", super::math::平均值);
        reg("[函数]mean 甲 ...其余", super::math::mean);
        reg("[函数]中位数 数值或数值数组 ...其余", super::math::中位数);
        reg("[函数]median 甲 ...其余", super::math::median);
        reg("[函数]方差 数值或数值数组 ...其余", super::math::方差);
        reg("[函数]variance 甲 ...其余", super::math::variance);
        reg("[函数]标准差 数值或数值数组 ...其余", super::math::标准差);
        reg("[函数]stddev 甲 ...其余", super::math::stddev);
        reg("[函数]净现值 折现率 现金流 ...其余", super::math::净现值);
        reg("[函数]NPV 甲 乙 ...其余", super::math::NPV);
        reg("[函数]内部收益率 现金流 ...其余", super::math::内部收益率);
        reg("[函数]IRR 甲 ...其余", super::math::IRR);
        reg("[函数]复数加 实部1 虚部1 实部2 虚部2", super::math::复数加);
        reg("[函数]复数减 实部1 虚部1 实部2 虚部2", super::math::复数减);
        reg("[函数]复数乘 实部1 虚部1 实部2 虚部2", super::math::复数乘);
        reg("[函数]复数除 实部1 虚部1 实部2 虚部2", super::math::复数除);
        reg("[函数]复数模 实部 虚部", super::math::复数模);
        reg("[函数]复数共轭 实部 虚部", super::math::复数共轭);
        reg("[函数]矩阵加 矩阵A 矩阵B", super::math::矩阵加);
        reg("[函数]矩阵减 矩阵A 矩阵B", super::math::矩阵减);
        reg("[函数]矩阵乘 矩阵A 矩阵B", super::math::矩阵乘);
        reg("[函数]矩阵转置 矩阵", super::math::矩阵转置);
        reg("[函数]矩阵行列式 矩阵", super::math::矩阵行列式);
        reg("[函数]矩阵逆 矩阵", super::math::矩阵逆);
    });
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 数组创建 ----
        reg("[函数]数组 文本", super::array::create::数组);
        reg("[函数]数组解析 文本", super::array::create::数组解析);
        reg("[函数]数组全零 ...形状", super::array::create::数组全零);
        reg("[函数]数组全一 ...形状", super::array::create::数组全一);
        reg("[函数]数组填充 值 ...形状", super::array::create::数组填充);
        reg("[函数]数组等差 起点 终点 步长", super::array::create::数组等差);
        reg("[函数]数组等分 起点 终点 个数", super::array::create::数组等分);
        reg("[函数]数组单位阵 行 列", super::array::create::数组单位阵);
        reg("[函数]数组对角 数组", super::array::create::数组对角);
        reg("[函数]数组形状 数组", super::array::create::数组形状);
        reg("[函数]数组维度 数组", super::array::create::数组维度);
        reg("[函数]数组元素数 数组", super::array::create::数组元素数);
        reg("[函数]数组变形 数组 ...形状", super::array::create::数组变形);
        reg("[函数]数组展平 数组", super::array::create::数组展平);
        reg("[函数]数组转置 数组 ...轴", super::array::create::数组转置);
        reg("[函数]数组拼接 数组1 ...数组2", super::array::create::数组拼接);
        reg("[函数]数组按轴拼接 轴 数组1 ...数组2", super::array::create::数组按轴拼接);
        reg("[函数]数组堆叠 数组1 ...数组2", super::array::create::数组堆叠);
        reg("[函数]数组拆分 数组 份数 轴", super::array::create::数组拆分);
        reg("[函数]数组重复 数组 次数 轴", super::array::create::数组重复);
        reg("[函数]数组追加 数组 值", super::array::create::数组追加);
        reg("[函数]数组删除 数组 索引 轴", super::array::create::数组删除);
        reg("[函数]数组取 数组 ...索引", super::array::create::数组取);
        reg("[函数]数组切片 一维数组 起 止 步长", super::array::create::数组切片);
        reg("[函数]数组反转 数组 轴", super::array::create::数组反转);
        reg("[函数]数组掩码 数组 条件数组", super::array::create::数组掩码);
        reg("[函数]数组条件选择 条件 真值 假值", super::array::create::数组条件选择);
        reg("[函数]数组非零 数组", super::array::create::数组非零);
        reg("[函数]数组查找 数组 值", super::array::create::数组查找);
        reg("[函数]数组排序 数组 轴 降序", super::array::create::数组排序);
        reg("[函数]数组排序索引 数组 轴 降序", super::array::create::数组排序索引);
        reg("[函数]数组唯一值 数组", super::array::create::数组唯一值);
        reg("[函数]数组去重 数组", super::array::create::数组去重);
        reg("[函数]数组文本 数组 小数位", super::array::create::数组文本);
        // ---- 数组运算 ----
        reg("[函数]数组加 数组1 数组2", super::array::ops::数组加);
        reg("[函数]数组减 数组1 数组2", super::array::ops::数组减);
        reg("[函数]数组乘 数组1 数组2", super::array::ops::数组乘);
        reg("[函数]数组除 数组1 数组2", super::array::ops::数组除);
        reg("[函数]数组整除 数组1 数组2", super::array::ops::数组整除);
        reg("[函数]数组取余 数组1 数组2", super::array::ops::数组取余);
        reg("[函数]数组幂 数组1 数组2", super::array::ops::数组幂);
        reg("[函数]数组取负 数组", super::array::ops::数组取负);
        reg("[函数]数组绝对值 数组", super::array::ops::数组绝对值);
        reg("[函数]数组平方根 数组", super::array::ops::数组平方根);
        reg("[函数]数组平方 数组", super::array::ops::数组平方);
        reg("[函数]数组指数 数组", super::array::ops::数组指数);
        reg("[函数]数组自然对数 数组", super::array::ops::数组自然对数);
        reg("[函数]数组对数 数组 底数", super::array::ops::数组对数);
        reg("[函数]数组正弦 数组", super::array::ops::数组正弦);
        reg("[函数]数组余弦 数组", super::array::ops::数组余弦);
        reg("[函数]数组正切 数组", super::array::ops::数组正切);
        reg("[函数]数组反正弦 数组", super::array::ops::数组反正弦);
        reg("[函数]数组反余弦 数组", super::array::ops::数组反余弦);
        reg("[函数]数组反正切 数组", super::array::ops::数组反正切);
        reg("[函数]数组双曲正弦 数组", super::array::ops::数组双曲正弦);
        reg("[函数]数组双曲余弦 数组", super::array::ops::数组双曲余弦);
        reg("[函数]数组双曲正切 数组", super::array::ops::数组双曲正切);
        reg("[函数]数组向下取整 数组", super::array::ops::数组向下取整);
        reg("[函数]数组向上取整 数组", super::array::ops::数组向上取整);
        reg("[函数]数组四舍五入 数组", super::array::ops::数组四舍五入);
        reg("[函数]数组取整 数组", super::array::ops::数组取整);
        reg("[函数]数组符号 数组", super::array::ops::数组符号);
        reg("[函数]数组裁剪 数组 最小值 最大值", super::array::ops::数组裁剪);
        reg("[函数]数组大于 数组1 数组2", super::array::ops::数组大于);
        reg("[函数]数组小于 数组1 数组2", super::array::ops::数组小于);
        reg("[函数]数组大于等于 数组1 数组2", super::array::ops::数组大于等于);
        reg("[函数]数组小于等于 数组1 数组2", super::array::ops::数组小于等于);
        reg("[函数]数组等于 数组1 数组2", super::array::ops::数组等于);
        reg("[函数]数组不等于 数组1 数组2", super::array::ops::数组不等于);
        reg("[函数]数组近似相等 数组1 数组2 绝对容差 相对容差", super::array::ops::数组近似相等);
        reg("[函数]数组逻辑与 数组1 数组2", super::array::ops::数组逻辑与);
        reg("[函数]数组逻辑或 数组1 数组2", super::array::ops::数组逻辑或);
        reg("[函数]数组逻辑异或 数组1 数组2", super::array::ops::数组逻辑异或);
        reg("[函数]数组逻辑非 数组", super::array::ops::数组逻辑非);
        reg("[函数]数组逐元素最大 数组1 数组2", super::array::ops::数组逐元素最大);
        );
        reg("[函数]数组逐元素最小 数组1 数组2", super::array::ops::数组逐元素最小);
        );
        reg("[函数]数组求和 数组 轴", super::array::ops::数组求和);
        reg("[函数]数组乘积 数组 轴", super::array::ops::数组乘积);
        reg("[函数]数组平均值 数组 轴", super::array::ops::数组平均值);
        reg("[函数]数组最大值 数组 轴", super::array::ops::数组最大值);
        reg("[函数]数组最小值 数组 轴", super::array::ops::数组最小值);
        reg("[函数]数组最大值下标 数组 轴", super::array::ops::数组最大值下标);
        );
        reg("[函数]数组最小值下标 数组 轴", super::array::ops::数组最小值下标);
        );
        reg("[函数]数组极差 数组 轴", super::array::ops::数组极差);
        reg("[函数]数组全部 数组 轴", super::array::ops::数组全部);
        reg("[函数]数组任意 数组 轴", super::array::ops::数组任意);
        reg("[函数]数组累计和 数组 轴", super::array::ops::数组累计和);
        reg("[函数]数组累计乘积 数组 轴", super::array::ops::数组累计乘积);
        reg("[函数]数组范数 数组 阶 轴", super::array::ops::数组范数);
        // ---- 数组统计 ----
        reg("[函数]数组中位数 数组 轴", super::array::stats::数组中位数);
        reg("[函数]数组分位数 数组 分位 轴", super::array::stats::数组分位数);
        reg("[函数]数组方差 数组 轴 自由度", super::array::stats::数组方差);
        reg("[函数]数组标准差 数组 轴 自由度", super::array::stats::数组标准差);
        reg("[函数]数组协方差 二维数组 自由度", super::array::stats::数组协方差);
        reg("[函数]数组相关系数 二维数组", super::array::stats::数组相关系数);
        reg("[函数]数组直方图 数组 箱数 最小 最大", super::array::stats::数组直方图);
        reg("[函数]数组随机 ...形状", super::array::stats::数组随机);
        reg("[函数]数组随机均匀 低 高 ...形状", super::array::stats::数组随机均匀);
        reg("[函数]数组随机正态 均值 标准差 ...形状", super::array::stats::数组随机正态);
        reg("[函数]数组随机整数 下界 上界 ...形状", super::array::stats::数组随机整数);
        reg("[函数]数组随机选择 数组 个数 有放回", super::array::stats::数组随机选择);
        reg("[函数]数组打乱 数组", super::array::stats::数组打乱);
        // ---- 线性代数 ----
        reg("[函数]数组点积 甲 乙", super::array::linalg::数组点积);
        reg("[函数]数组矩阵乘 甲 乙", super::array::linalg::数组矩阵乘);
        reg("[函数]数组外积 甲 乙", super::array::linalg::数组外积);
        reg("[函数]数组行列式 方阵", super::array::linalg::数组行列式);
        reg("[函数]数组逆矩阵 方阵", super::array::linalg::数组逆矩阵);
        reg("[函数]数组解方程 系数方阵 右端项", super::array::linalg::数组解方程);
        reg("[函数]数组最小二乘 系数矩阵 观测值", super::array::linalg::数组最小二乘);
        reg("[函数]数组迹 二维数组", super::array::linalg::数组迹);
        reg("[函数]数组特征值 对称方阵", super::array::linalg::数组特征值);
        reg("[函数]数组特征分解 对称方阵", super::array::linalg::数组特征分解);
        reg("[函数]数组秩 二维数组", super::array::linalg::数组秩);
        // ---- 高阶函数 ----
        reg("[函数]数组映射 数组 回调", super::array::hof::map);
        reg("[函数]数组过滤 数组 回调", super::array::hof::filter);
        reg("[函数]数组归约 数组 初始值 回调", super::array::hof::reduce);
        reg("[函数]数组排序By 数组 回调 降序", super::array::hof::sort_by);
        reg("[函数]数组排序键 数组 字段 降序", super::array::hof::sort_by_key);
    });
    with_scope(Scope::new(BuiltinCategory::Math), || {
        // ---- 随机 ----
        reg("[函数]设置随机种子 种子", super::rand::rand_seed);
        reg("[函数]随机种子 甲", super::rand::rand_seed);
        reg("[函数]seed 甲", super::rand::rand_seed);
        reg("[函数]随机小数 最小值 最大值", super::rand::rand_float);
        reg("[函数]randfloat 甲 乙", super::rand::rand_float);
        reg("[函数]正态分布 均值 标准差", super::rand::rand_normal);
        reg("[函数]normal 甲 乙", super::rand::rand_normal);
        reg("[函数]指数分布 λ", super::rand::rand_exp_dist);
        reg("[函数]expdist 甲", super::rand::rand_exp_dist);
        reg("[函数]随机文本 文本 分隔符", super::rand::rand_string);
        reg("[函数]随机数 最小值 最大值", super::rand::do_rand_num);
        reg("[函数]随机大小字母 个数", super::rand::随机大小字母);
        reg("[函数]随机大写字母 个数", super::rand::随机大写字母);
        reg("[函数]随机小写字母 个数", super::rand::随机小写字母);
        reg("[函数]随机大小字母数字 个数", super::rand::随机大小字母数字);
        reg("[函数]随机小写字母数字 个数", super::rand::随机小写字母数字);
        reg("[函数]随机大写字母数字 个数", super::rand::随机大写字母数字);
        reg("[函数]随机数字 个数", super::rand::随机数字);
    });

    // ========================================================================
    // 编解码（Codec）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Codec), || {
        // ---- 编码 ----
        reg("[函数]编码 编码名 内容", super::encode::编码);
        reg("[函数]解码 编码名 内容", super::encode::解码);
        reg("[函数]MD5编码 内容", super::encode::MD5编码);
        reg("[函数]B64编码 内容", super::encode::B64编码);
        reg("[函数]B64解码 内容", super::encode::B64解码);
        reg("[函数]URL编码 内容", super::encode::URL编码);
        reg("[函数]URL解码 内容", super::encode::URL解码);
        reg("[函数]URL链接编码 url", super::encode::URL链接编码);
        reg("[函数]URL规范编码 内容", super::encode::URL规范编码);
        reg("[函数]URL链接解码 url", super::encode::URL链接解码);
        reg("[函数]sha256 文本", super::encode::sha256);
        reg("[函数]sha512 文本", super::encode::sha512);
        reg("[函数]SHA512 文本", super::encode::SHA512);
        reg("[函数]字节转文本 字节", super::encode::字节转文本);
        reg("[函数]文本转字节 文本", super::encode::文本转字节);
        reg("[函数]是文本字节 字节", super::encode::是文本字节);
        reg("[函数]字节截取 字节 起 长", super::encode::字节截取);
        reg("[函数]sha1 文本", super::encode::sha1);
        reg("[函数]HMAC_SHA1 密钥 消息", super::encode::HMAC_SHA1);
        reg("[函数]HMAC_SHA256 密钥 消息", super::encode::HMAC_SHA256);
        reg("[函数]HMAC_SHA512 密钥 消息", super::encode::HMAC_SHA512);
        reg("[函数]PBKDF2 密码 盐 迭代次数 输出字节数 算法", super::encode::PBKDF2);
        reg("[函数]整数转字节 整数 宽度", super::encode::整数转字节);
        reg("[函数]整数转字节大端 整数 宽度", super::encode::整数转字节大端);
        reg("[函数]字节长度 甲", super::encode::字节长度);
        reg("[函数]字节转整数 字节 起始 长度 大端", super::encode::字节转整数);
        reg("[函数]字节拼接 甲 乙 ...其余", super::encode::字节拼接);
        reg("[函数]重复字节 字节 次数", super::encode::重复字节);
        reg("[函数]浮点转字节 数值 大端", super::encode::浮点转字节);
        reg("[函数]字节转浮点 字节 起始 大端", super::encode::字节转浮点);
        reg("[函数]MD转义 文本", super::encode::MD转义);
        reg("[函数]MIME类型 后缀或路径", super::encode::MIME类型);
        reg("[函数]加密词库 路径", super::encode::加密词库);
        // ---- 加密 ----
        reg("[函数]AES_CBC加密 密钥 IV 明文", super::crypto::AES_CBC加密);
        reg("[函数]AES_CBC解密 密钥 IV 密文", super::crypto::AES_CBC解密);
        reg("[函数]AES_CBC解密原始 密钥 IV 密文base64", super::crypto::AES_CBC解密原始);
        reg("[函数]AES_CBC加密原始 密钥 IV 明文", super::crypto::AES_CBC加密原始);
        reg("[函数]AES_ECB加密原始 密钥 明文", super::crypto::AES_ECB加密原始);
        reg("[函数]AES_ECB解密原始 密钥 密文", super::crypto::AES_ECB解密原始);
        reg("[函数]AES_GCM加密 密钥 明文", super::crypto::AES_GCM加密);
        reg("[函数]AES_GCM解密 密钥 密文", super::crypto::AES_GCM解密);
        reg("[函数]ChaCha20_Poly1305加密 32字节密钥 明文", super::crypto::ChaCha20_Poly1305加密);
        );
        reg("[函数]ChaCha20_Poly1305解密 32字节密钥 十六进制密文", super::crypto::ChaCha20_Poly1305解密);
        );
        reg("[函数]AES_CTR加密 密钥 IV 明文", super::crypto::AES_CTR加密);
        reg("[函数]AES_CTR解密 密钥 IV 密文", super::crypto::AES_CTR解密);
        reg("[函数]RSA生成密钥 位数", super::crypto::RSA生成密钥);
        reg("[函数]RSA加密 公钥 明文", super::crypto::RSA加密);
        reg("[函数]RSA解密 私钥 密文", super::crypto::RSA解密);
        reg("[函数]Ed25519种子大小", super::crypto::Ed25519种子大小);
        reg("[函数]Ed25519生成密钥", super::crypto::Ed25519生成密钥);
        reg("[函数]Ed25519从种子生成密钥 种子", super::crypto::Ed25519从种子生成密钥);
        );
        reg("[函数]Ed25519签名 私钥 消息", super::crypto::Ed25519签名);
        reg("[函数]Ed25519验证签名 公钥 消息 签名", super::crypto::Ed25519验证签名);
        reg("[函数]Ed25519公钥转换为Curve25519 公钥", super::crypto::Ed25519公钥转换为Curve25519);
        );
        reg("[函数]Ed25519私钥转换为Curve25519 私钥", super::crypto::Ed25519私钥转换为Curve25519);
        );
        reg("[函数]Ed25519从Curve25519生成密钥 私钥 公钥", super::crypto::Ed25519从Curve25519生成密钥);
        );
        // ---- 鉴权 ----
        reg("[函数]令牌签发 载荷 密钥 有效期 签发者", super::auth::token_sign);
        reg("[函数]令牌校验 令牌 密钥 签发者", super::auth::token_verify);
        reg("[函数]令牌载荷 令牌", super::auth::token_payload);
        reg("[函数]动态口令 密钥 甲 乙 丙", super::auth::totp_code);
        reg("[函数]动态口令校验 密钥 码 甲 乙 丙", super::auth::totp_verify);
        reg("[函数]密码哈希 密码", super::auth::password_hash);
        reg("[函数]密码校验 密码 哈希", super::auth::password_verify);
        reg("[函数]随机令牌 字节数", super::auth::random_token);
        reg("[函数]随机字节 字节数", super::auth::random_bytes);
        reg("[函数]随机整数 最小值 最大值", super::auth::random_int);
    });

    // ========================================================================
    // 文件（Io）
    // ========================================================================
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Io).desktop(), || {
        // ---- 压缩归档 ----
        reg("[函数]压缩包列表 压缩包路径", super::archive::list);
    });
    with_scope(Scope::new(BuiltinCategory::Io), || {
        super::file::setup();
        // ---- 文件 ----
        reg("[函数]读 路径 键 默认值", super::file::读);
        reg_void("[函数]写 路径 键 数据", super::file::写);
        reg("[函数]读写 路径 键 默认值", super::file::读写);
        reg_void("[函数]写文件 路径 数据", super::file::写文件);
        reg_void("[函数]追加写文件 路径 内容", super::file::追加写文件);
        reg("[函数]读文件 路径 默认值", super::file::读文件);
        reg("[函数]读字节 路径", super::file::读字节);
        reg("[函数]读文件范围 路径 起始字节 长度", super::file::读文件范围);
        reg("[函数]读文件_随机一行 路径 默认值", super::file::读文件_随机一行);
        reg("[函数]读文件_行数 路径 默认值", super::file::读文件_行数);
        reg("[函数]读文件行 路径 起始行 行数 默认值", super::file::读文件行);
        reg("[函数]读文件MD5 路径", super::file::读文件MD5);
        reg("[函数]读文件SHA256 路径", super::file::读文件SHA256);
        reg("[函数]读文件SHA512 路径", super::file::读文件SHA512);
        reg("[函数]文件后缀 路径", super::file::文件后缀);
        reg("[函数]存在文件 路径", super::file::存在文件);
        reg("[函数]存在文件夹 路径", super::file::存在文件夹);
        reg("[函数]存在文件或文件夹 路径", super::file::存在文件或文件夹);
        reg_void("[函数]设置工作目录 目录", super::file::设置工作目录);
        reg_void("[函数]创建文件夹 路径", super::file::创建文件夹);
        reg_void("[函数]删除文件 路径", super::file::删除文件);
        reg_void("[函数]删除文件夹 路径", super::file::删除文件夹);
        reg("[函数]文件夹列表 目录", super::file::文件夹列表);
        reg("[函数]目录条目 目录", super::file::目录条目);
        reg_void("[函数]B64写文件 路径 base64文本 追加", super::file::B64写文件);
        reg_void("[函数]追加文件 目标 源", super::file::追加文件);
        reg("[函数]文件名 路径", super::file::文件名);
        reg("[函数]搜索文件 目录 关键词 是否递归 是否正则", super::file::搜索文件);
        reg("[函数]文件列表 目录", super::file::文件列表);
        reg("[函数]随机文件名 文件夹路径", super::file::随机文件名);
        reg("[函数]随机文件夹名 文件夹路径", super::file::随机文件夹名);
        reg("[函数]文件夹大小 路径", super::file::文件夹大小);
        reg("[函数]文件大小 路径", super::file::文件大小);
        reg("[函数]重命名 路径 新名称", super::file::重命名);
        reg("[函数]复制粘贴 源 目标", super::file::复制粘贴);
        #[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
        reg("[函数]下载文件 地址 保存路径 线程数 打印进度", super::file::下载文件);
        reg("[函数]文件属性 路径", super::file::文件属性);
        reg("[函数]设置文件属性 路径 属性", super::file::设置文件属性);
        reg_void("[函数]追加字节 甲 乙", super::file::追加字节);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]创建临时目录 前缀", super::file::创建临时目录);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]临时写文件 内容 扩展名", super::file::临时写文件);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]清理临时目录 路径", super::file::清理临时目录);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]加文件锁 路径 模式 超时毫秒", super::file::加文件锁);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]释放文件锁 锁编号", super::file::释放文件锁);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]打开文件 路径 模式", super::file::file_object::open_func);
        // ---- 路径 ----
        reg("[函数]路径合并 参数1 ...参数2", super::path::join);
        reg("[函数]绝对路径 路径", super::path::absolute);
        reg("[函数]父路径 路径 层数", super::path::parent);
        reg("[函数]路径规范 路径", super::path::canonical);
        reg("[函数]相对路径 目标 起点", super::path::relative);
        reg("[函数]路径后缀 路径", super::path::extension);
        reg("[函数]路径文件名 路径", super::path::file_name);
        reg("[函数]路径目录 路径", super::path::directory);
        super::zip::setup();
        // ---- 压缩 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]备份服务器", super::zip::backup_server);
        reg("[函数]打开压缩文件 路径 ...模式", super::zip::open_zip_file);
    });
    #[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Io).desktop().feature("notify"),
        || {
            // ---- 目录监视 ----
            reg("[函数]监视目录 回调函数 目录 排除文件 含内容 内容排除", super::watch::start_watch);
        },
    );

    // ========================================================================
    // 网络（Net）
    // ========================================================================
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Net).desktop(), || {
        // ---- HTTP 服务 ----
        reg("[函数]设置头部 头部名称 值", super::http::设置头部);
        reg_void("[函数]设置cookie 名称 值 有效期秒 路径 HttpOnly SameSite Secure", super::http::set_cookie);
        reg("[函数]响应状态 状态码", super::http::响应状态);
        reg("[函数]get 键 默认值", super::http::get);
        reg("[函数]post 键 默认值", super::http::post);
        reg("[函数]输出片段 文本", super::http::输出片段);
        reg("[函数]输出文件 文件路径", super::http::输出文件);
        reg("[函数]输出静态 文件路径 缓存秒数", super::http::输出静态);
        reg("[函数]执行词库函数 文件路径 函数名 ...参数", super::http::执行词库函数);
        reg("[函数]执行网页词库文件 甲", super::http::执行网页词库文件);
        reg("[函数]执行网页词库 甲", super::http::执行网页词库);
        reg("[函数]执行PHP网页词库 甲", super::http::执行PHP网页词库);
        reg("[函数]执行PHP网页词库文件 甲", super::http::执行PHP网页词库文件);
        );
        reg("[函数]编译词库 甲", super::http::编译词库);
        reg("[函数]创建执行 工作目录 甲", super::http::创建执行);
        // ---- 套接字 ----
        reg("[函数]创建TCP服务 监听地址", super::socket::创建TCP服务);
        reg("[函数]创建TCP连接 主机 端口", super::socket::创建TCP连接);
        reg("[函数]创建TLS连接 主机 端口 服务器名 证书路径 ...其余", super::socket::创建TLS连接);
        // ---- 邮件 ----
        reg("[函数]创建邮件 链接 端口 账号 密码 昵称", super::mail::email_create);
        // ---- 服务器 ----
        reg("[函数]创建服务器 监听地址", super::server::创建服务器);
        reg("[函数]创建WS 访问路径 会话入口 跨域 子协议", super::server::创建WS);
        reg("[函数]终止服务器 延迟毫秒", super::server::终止服务器);
        reg("[函数]WS连接 地址 自动重连 心跳毫秒 请求头", super::server::ws_connect);
        reg("[函数]WS广播 路径前缀 文本", super::server::WS广播);
        reg("[函数]注册路由 方法 路径 词库/函数值 触发词 甲", super::server::注册路由);
        reg("[函数]取消路由 方法 路径", super::server::取消路由);
        // ---- 会话 ----
        reg("[函数]设置会话 名称 值 有效期秒", super::session::save_session);
        reg("[函数]轮换会话 名称 值 有效期秒", super::session::save_session);
        reg("[函数]读取会话 名称", super::session::read_session);
        reg("[函数]删除会话 名称", super::session::delete_session);
        reg("[函数]CSRF令牌", super::session::csrf_token);
        reg("[函数]CSRF校验 令牌", super::session::csrf_check);
        reg("[函数]CSRF校验请求", super::session::csrf_check_request);
        reg("[函数]cookie 名称 默认值", super::session::read_cookie);
        reg("[函数]登录检查 账号 最多失败次数 窗口秒", super::session::login_check);
        reg("[函数]登录失败 账号 最多失败次数", super::session::login_failed);
        reg("[函数]登录成功 账号", super::session::login_success);
        // ---- 通道 ----
        reg("[函数]创建通道 容量 甲", super::channel::create_channel);
        reg("[函数]选择通道 通道 ...超时毫秒", super::channel::select);
        // ---- 机器人 ----
        reg("[函数]注册机器人 甲 乙 丙 丁", super::bot::注册机器人);
        reg("[函数]机器人状态 平台 账号 运行状态 昵称 头像 最后错误", super::bot::机器人状态);
        reg("[函数]取机器人状态 平台 账号", super::bot::取机器人状态);
        reg("[函数]重载机器人 平台 配置", super::bot::重载机器人);
        reg("[函数]机器人移除 平台 账号", super::bot::机器人移除);
    });
    #[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Net)
            .desktop()
            .feature("http-client"),
        || {
            // ---- HTTP 客户端 ----
            reg("[函数]访问 url 请求头", super::net::access_get);
            reg("[函数]访问POST url 数据 请求头", super::net::access_post);
            reg("[函数]访问上传 url 字段名 文件名 数据 请求头 附加字段", super::net::access_upload);
            reg("[函数]访问方法 方法 url 数据 请求头", super::net::access_method);
            reg("[函数]访问转发 url", super::net::request_forward);
            reg("[函数]创建访问 url", super::net::new_request);
            reg("[函数]腾讯接口 SecretId SecretKey 域名 服务 接口 版本 地域", super::net::tencent_get_api);
        },
    );
    #[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Net).desktop().feature("dns"),
        || {
            // ---- DNS ----
            reg("[函数]解析域名 域名 记录类型", super::dns::dns_resolve);
            reg("[函数]域名解析 域名 记录类型", super::dns::dns_resolve);
            reg("[函数]DNS解析 域名 记录类型", super::dns::dns_resolve);
        },
    );

    // ========================================================================
    // 数据（Data）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Data), || {
        // ---- 配置 ----
        reg("[函数]读配置 配置文件 键 默认值", super::config::读配置);
        reg("[函数]读配置文本 文本 格式 键 默认值", super::config::读配置文本);
        reg("[函数]配置值 配置文件 键 默认值", super::config::配置值);
        reg("[函数]配置节 配置文件 前缀", super::config::配置节);
        reg_void("[函数]删配置节 配置文件 节名", super::config::删配置节);
        reg_void("[函数]写配置 配置文件 键 值", super::config::写配置);
        reg("[函数]校验配置 配置文件 规则", super::config::校验配置);
        reg("[函数]配置密钥 配置文件 键", super::config::配置密钥);
        // ---- JSON ----
        reg("[函数]JSON解析 JSON 键 ...其余", super::json::query_json);
        reg("[函数]json解析 甲 乙 ...其余", super::json::query_json);
        reg("[函数]JSON判断 JSON", super::json::is_json_fn);
        reg("[函数]JSON设置 JSON 键 值 ...其余", super::json::JSON设置);
        reg("[函数]JSON设置文本 JSON 键 值 ...其余", super::json::JSON设置文本);
        reg("[函数]JSON追加 JSON 值 甲", super::json::JSON追加);
        reg_signature("JSON追加", "容器=任意 键=文本 值=任意");
        reg("[函数]JSON追加文本 JSON 值 甲", super::json::JSON追加文本);
        reg("[函数]JSON删 JSON 键 ...其余", super::json::json_delete);
        reg("[函数]JSON删值 数组 值 ...其余", super::json::json_delete_value);
        reg("[函数]JSON存在 JSON 键", super::json::json_is_key);
        reg("[函数]JSON长度 JSON", super::json::json_len);
        reg("[函数]JSON全部键 JSON", super::json::json_keys);
        reg("[函数]JSON美化 JSON 缩进", super::json::json_pretty_print);
        reg("[函数]JSON重名解析 JSON 路径", super::json::json_query_by_name);
        reg("[函数]JSON查找文本 JSON 文本", super::json::JSON查找文本);
        reg("[函数]JSON模糊查找文本 JSON 文本", super::json::JSON模糊查找文本);
        reg("[函数]JSON正则查找文本 JSON 正则表达式", super::json::JSON正则查找文本);
        reg("[函数]JSON拆分 JSON 数量", super::json::json_split);
        reg("[函数]校验JSON 数据 模式", super::json::json_validate);
        reg("[函数]json校验 数据 模式", super::json::json_validate);
        reg("[函数]JSON模式 类型表达式", super::json::json_schema_of_type);
        reg("[函数]json模式 类型表达式", super::json::json_schema_of_type);
        // ---- XML ----
        reg("[函数]XML解析 XML文本", super::xml::xml_parse);
        reg("[函数]XML生成 节点对象", super::xml::xml_generate);
        // ---- TOML ----
        reg("[函数]TOML解析 TOML文本", super::toml_doc::toml_parse);
        reg("[函数]TOML生成 配置对象", super::toml_doc::toml_generate);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Data).desktop(), || {
        super::db::setup();
        // ---- 数据库 ----
        reg("[函数]打开数据库 类型 路径 失败默认值", super::db::打开数据库);
        // ---- SQLite ----
        #[cfg(feature = "sqlite")]
        reg("[函数]打开sqlite 文件路径 失败默认值", super::db::sqlite::打开sqlite);
        #[cfg(feature = "sqlite")]
        reg("[函数]读sqlite 文件路径 键 默认值", super::db::sqlite::读sqlite);
        #[cfg(feature = "sqlite")]
        reg("[函数]写sqlite 文件路径 键 值", super::db::sqlite::写sqlite);
    });

    // ========================================================================
    // 媒体（Media）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::Media), || {
        // ---- 二维码 ----
        reg("[函数]二维码矩阵 文本 纠错级别", super::qr::qr_matrix);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Media).desktop(), || {
        // ---- 音频 ----
        reg("[函数]播放声音 文件路径 音量", super::audio::play);
        reg("[函数]停止声音", super::audio::stop);
    });
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media)
            .desktop()
            .feature("image"),
        || {
            // ---- 图片 ----
            reg("[函数]创建画布 高 宽 背景色 图片", super::image::创建画布);
            reg("[函数]获取画笔颜色 颜色 甲 乙 丙", super::image::获取画笔颜色);
            reg("[函数]写图片 文件路径 数据", super::image::写图片);
            reg("[函数]读图片 文件路径 默认值", super::image::读图片);
            reg("[函数]GIF拆帧 图片", super::image::GIF拆帧);
            reg("[函数]图片相似度 图片1 图片2", super::image::图片相似度);
            reg("[函数]图片最多颜色 图片", super::image::图片最多颜色);
            reg("[函数]图片平均颜色 图片", super::image::图片平均颜色);
        },
    );
    #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media).desktop().feature("ui"),
        || {
            // ---- 窗口组件 ----
            reg("[函数]创建窗口 标题", super::ui::builder::window_new);
            reg("[函数]等待垂直同步", super::ui::等待垂直同步);
            reg("[函数]屏幕尺寸", super::ui::屏幕尺寸);
            reg("[函数]屏幕列表", super::ui::屏幕列表);
        },
    );

    // ========================================================================
    // 系统（System）
    // ========================================================================
    with_scope(Scope::new(BuiltinCategory::System), || {
        // ---- 日志 ----
        reg("[函数]日志 内容 级别", super::log::日志);
        reg("[函数]打印 内容 ...其余", super::log::打印);
        reg("[函数]控制台日志 起始行 行数", super::log::控制台日志);
        reg("[函数]清空控制台日志", super::log::清空控制台日志);
        reg("[函数]执行命令 命令 ...其余", super::log::执行命令);
        reg("[函数]写日志 级别 消息 字段", super::log::写日志);
        reg("[函数]日志级别", super::log::日志级别);
        reg("[函数]设置日志级别 级别", super::log::设置日志级别);
        reg("[函数]设置日志格式 格式", super::log::设置日志格式);
        reg("[函数]设置日志文件 文件路径 最大字节 保留个数", super::log::设置日志文件);
        reg("[函数]关闭日志文件", super::log::关闭日志文件);
        reg("[函数]开始追踪 名称", super::log::开始追踪);
        reg("[函数]结束追踪", super::log::结束追踪);
        reg("[函数]追踪编号", super::log::追踪编号);
        reg("[函数]开始Span 名称", super::log::开始Span);
        reg("[函数]结束Span", super::log::结束Span);
        // ---- 内存 ----
        reg("[函数]内存用量", super::memory::内存用量);
        reg("[函数]内存上限", super::memory::内存上限);
        // ---- 监控 ----
        reg("[函数]开启运行监听", super::monitor::开启运行监听);
        reg("[函数]关闭运行监听", super::monitor::关闭运行监听);
        reg("[函数]运行监听状态", super::monitor::运行监听状态);
        reg("[函数]运行监听数据", super::monitor::运行监听数据);
        reg("[函数]清空运行监听", super::monitor::清空运行监听);
        // ---- 信息 ----
        reg("[函数]比较最新版本号 本地版本 远端版本", super::info::比较最新版本号);
        reg("[函数]环境变量 名称 默认值", super::info::环境变量);
        reg("[函数]主机 查询项", super::info::主机);
        // ---- 命令 ----
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]启动进程 程序 ...参数", super::cmd::启动进程);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]进程列表 过滤文本", super::cmd::进程列表);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]进程信息 pid", super::cmd::进程信息);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]结束进程 pid 强制", super::cmd::结束进程);
        reg("[函数]创建终端 程序 ...参数", super::cmd::创建终端);
        reg("[函数]创建Shell终端 命令 ...其余", super::cmd::创建Shell终端);
        reg("[函数]MC终端颜色 文本", super::cmd::MC终端颜色);
        reg("[函数]输入", super::cmd::输入);
        // ---- 时间 ----
        reg("[函数]当前时间戳", super::time::当前时间戳);
        reg("[函数]高精度时间", super::time::高精度时间);
        reg("[函数]时间戳转时间 时间戳 格式", super::time::timestamp_to_time);
        reg("[函数]时间转时间戳 时间文本 格式", super::time::time_to_timestamp);
        reg("[函数]时间间隔 开始时间", super::time::time_since);
        reg("[函数]当前日期", super::time::当前日期);
        reg("[函数]当前时间", super::time::当前时间);
        reg("[函数]时间解析 时间文本 格式", super::time::time_parse);
        reg("[函数]时间格式化 时间戳或秒数 格式或时长模式", super::time::time_format);
        reg("[函数]时间加减 时间 数量 单位 甲", super::time::time_add);
        reg("[函数]时间戳加减 时间戳 数量 单位", super::time::time_add_ts);
        reg("[函数]时间差 开始时间 结束时间 单位", super::time::time_diff);
        reg("[函数]时间比较 时间甲 时间乙", super::time::time_cmp);
        reg("[函数]工作日加减 日期 天数", super::time::workday_add);
        reg("[函数]是否周末 日期", super::time::is_weekend);
        reg("[函数]月初 日期", super::time::month_start);
        reg("[函数]月末 日期", super::time::month_end);
        reg("[函数]相对时间 时间", super::time::relative_time);
    });

    with_scope(Scope::new(BuiltinCategory::System), || {
        // ---- 租户（security::tenant） ----
        reg("[函数]设置租户 名字", crate::security::tenant::builtin_set);
        reg("[函数]当前租户", crate::security::tenant::builtin_current);
        );
        reg("[函数]租户目录", crate::security::tenant::builtin_dir);
        reg("[函数]清除租户", crate::security::tenant::builtin_clear);
        reg("[函数]租户密钥 相对路径", crate::security::tenant::builtin_key);
    });
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), || {
        // ---- 系统 ----
        reg("[函数]库已加载 库名", super::sys::库已加载);
        reg("[函数]库已启用 库名", super::sys::库已启用);
        reg("[函数]回收库 库名", super::sys::回收库);
        reg("[函数]SHA256 文本", super::sys::SHA256);
        reg("[函数]程序参数", super::sys::程序参数);
        reg("[函数]读参数 名称", super::sys::读参数);
        reg("[函数]词库信息 路径", super::sys::词库信息);
        reg("[函数]函数签名", super::sys::函数签名);
        reg("[函数]格式化词库 源码", super::sys::格式化词库);
        reg("[函数]格式化网页词库 源码", super::sys::格式化网页词库);
        #[cfg(not(target_arch = "wasm32"))]
        reg("[函数]系统状态", super::sys::系统状态);
        #[cfg(target_arch = "wasm32")]
        reg("[函数]系统状态", super::sys::系统状态_wasm);
        // ---- 自启动 ----
        reg("[函数]设置自启动 开关", super::autostart::set_autostart);
        reg("[函数]取自启动", super::autostart::get_autostart);
        // ---- 后台 ----
        reg("[函数]设置后台 开关", super::background::set_background);
        reg("[函数]取自后台", super::background::get_background);
        // ---- 程序信息 ----
        reg("[函数]程序信息 路径", super::program_info::program_info);
        // ---- 扩展能力 ----
        reg("[函数]捕获输出", super::ext::capture_output);
        reg("[函数]拦截输出", super::ext::intercept_output);
        reg("[函数]延迟 毫秒", super::ext::app_sleep);
        reg("[函数]重启", super::ext::restart_process);
        #[cfg(feature = "html")]
        reg("[函数]HTML解析 HTML ...路径", super::ext::HTML解析);
        #[cfg(feature = "html")]
        reg("[函数]HTML文本 甲 ...其余", super::ext::HTML文本);
        reg("[函数]HTML编码 内容", super::ext::HTML编码);
        reg("[函数]HTML解码 内容", super::ext::HTML解码);
        #[cfg(feature = "markdown")]
        reg("[函数]MD转HTML 文本", super::ext::markdown_to_html);
        // ---- 调试运行 ----
        reg("[函数]调试执行 路径 触发词 超时秒 文档沙箱 内联 源码 变量JSON", super::debugrun::调试执行);
        reg("[函数]测试词库 路径 过滤词 超时秒", super::debugrun::测试词库);
        reg("[函数]词库规则检查 路径 内联源码 strict", super::debugrun::词库规则检查);
        reg("[函数]预编译检查 路径 内联源码 strict", super::debugrun::预编译检查);
        // ---- 调试会话 ----
        reg("[函数]调试会话 十六进制命令JSON", super::debug_session::调试会话);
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
