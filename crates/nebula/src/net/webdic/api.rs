use super::*;

/// 以 main（[f]main）为触发词执行被 HTTP 访问的 .n API 词库。
pub(super) fn render_api_file(path: &str, web_root: &str, req: &HttpRequest) -> Result<HttpResponse> {
    let mut dic = NebulaDic::from_file(path)?;
    let ctx = WebCtx::build(req, web_root);
    dic.val.scope = ctx.g.clone();
    {
        let bv = dic.build_mut();
        bv.my_func = ctx.funcs.clone();
    }
    let out = dic_run(&dic, crate::runtime::core::model::MAIN_TRIGGER);
    Ok(ctx.into_response(out, false))
}

/// .md 转 HTML：对应默认路由处理里 $MD转HTML$ + markdown-body 模板。
pub(super) fn render_md_file(path: &str, web_root: &str, req: &HttpRequest) -> Option<HttpResponse> {
    if !crate::builtins::has_func("MD转HTML") {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let ctx = WebCtx::build(req, web_root);
    let block = block_dic(ctx.funcs.clone());
    ctx.g.set("md内容源", Value::Str(text));
    let converted = run_block(&block, &ctx.g, &prepare_block("$MD转HTML %md内容源%$")).0;
    let html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"UTF-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<link rel=\"stylesheet\" href=\"https://cdnjs.cloudflare.com/ajax/libs/github-markdown-css/4.0.0/github-markdown.min.css\">\
</head><body><article class=\"markdown-body\">{}</article></body></html>",
        converted
    );
    Some(ctx.into_response(html, true))
}

/// 读取 .wn 文件并渲染。
pub(super) fn render_web_file(path: &str, web_root: &str, req: &HttpRequest) -> Result<HttpResponse> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let ctx = WebCtx::build(req, web_root);
    let block = block_dic(ctx.funcs.clone());
    let out = run_web_dic(&text, &block, &ctx.g);
    Ok(ctx.into_response(out, true))
}
