//! 网页端 HTML 渲染：完整文档 / 片段 / 头部与默认样式表。

use super::action::bridge_script;
use super::builder::HtmlState;

/// 转义 HTML 文本 / 属性（与 `HTML编码` 保持一致）。
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            _ => out.push(c),
        }
    }
    out
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn render_simple(tag: &str, attrs: &[(String, String)]) -> String {
    let mut s = format!("<{}", tag);
    for (k, v) in attrs {
        s.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    s.push('>');
    s
}

pub(crate) fn render_body(st: &HtmlState) -> String {
    let mut sb = String::new();
    for (i, &id) in st.body.iter().enumerate() {
        if i > 0 {
            sb.push('\n');
        }
        render_html_node(&mut sb, st, id, "");
    }
    if !st.actions.is_empty() {
        sb.push_str("  <script>\n");
        sb.push_str(bridge_script());
        sb.push_str("  </script>\n");
    }
    sb
}

pub(crate) fn render_head(st: &HtmlState) -> String {
    let mut sb = String::new();
    sb.push_str("  <meta charset=\"UTF-8\">\n");
    let has_viewport = st.metas.iter().any(|m| {
        m.attrs
            .iter()
            .any(|(k, v)| k == "name" && v.eq_ignore_ascii_case("viewport"))
    });
    if !has_viewport {
        sb.push_str(
            "  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0, viewport-fit=cover\">\n",
        );
    }
    let has_icon = st
        .metas
        .iter()
        .any(|m| m.attrs.iter().any(|(k, v)| k == "rel" && v.eq_ignore_ascii_case("icon")));
    if !has_icon {
        sb.push_str("  <link rel=\"icon\" href=\"/favicon.ico\">\n");
    }
    if !st.title.is_empty() {
        sb.push_str(&format!("  <title>{}</title>\n", html_escape(&st.title)));
    }
    for meta in &st.metas {
        sb.push_str(&format!("  {}\n", render_simple(&meta.tag, &meta.attrs)));
    }
    sb.push_str("  <style>\n");
    sb.push_str(HTML_DEFAULT_STYLE);
    sb.push_str("\n  </style>\n");
    for s in &st.styles {
        sb.push_str(&format!("  <style>\n{}\n  </style>\n", s));
    }
    sb
}

pub(crate) fn render_full(st: &HtmlState) -> String {
    let mut sb = String::new();
    sb.push_str("<!DOCTYPE html>\n");
    sb.push_str(&format!("<html lang=\"{}\">\n", html_escape(&st.lang)));
    sb.push_str("<head>\n");
    sb.push_str(&render_head(st));
    sb.push_str("</head>\n");
    sb.push_str("<body");
    for (k, v) in &st.body_attrs {
        sb.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    sb.push_str(">\n");
    let body = render_body(st);
    if !body.is_empty() {
        sb.push_str(&body);
        sb.push('\n');
    }
    for s in &st.scripts {
        sb.push_str(&format!("  <script>\n{}\n  </script>\n", s));
    }
    sb.push_str("</body>\n</html>");
    sb
}

fn render_html_node(sb: &mut String, st: &HtmlState, id: usize, indent: &str) {
    let n = &st.nodes[id];
    if n.tag.is_empty() {
        sb.push_str(indent);
        sb.push_str(&n.text);
        return;
    }
    sb.push_str(indent);
    sb.push_str(&format!("<{}", n.tag));
    for (k, v) in &n.attrs {
        sb.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    sb.push('>');
    if is_void_tag(&n.tag) {
        return;
    }
    if !n.text.is_empty() {
        if n.raw {
            sb.push_str(&n.text);
        } else {
            sb.push_str(&html_escape(&n.text));
        }
    }
    if !n.children.is_empty() {
        sb.push('\n');
        for &c in &n.children {
            render_html_node(sb, st, c, &format!("{}  ", indent));
            sb.push('\n');
        }
        sb.push_str(indent);
    }
    sb.push_str(&format!("</{}>", n.tag));
}

pub(crate) const HTML_DEFAULT_STYLE: &str = r##":root{--nebula-primary:#4f46e5;--nebula-primary-dark:#4338ca;--nebula-bg:#f5f6fa;--nebula-surface:#ffffff;--nebula-text:#1f2937;--nebula-muted:#6b7280;--nebula-border:#e5e7eb;--nebula-radius:12px;--nebula-shadow:0 1px 2px rgba(16,24,40,.05),0 10px 30px -18px rgba(16,24,40,.35);--nebula-ring:0 0 0 3px rgba(79,70,229,.18);--nebula-hero-from:#4f46e5;--nebula-hero-to:#7c3aed;--nebula-badge-bg:rgba(79,70,229,.12);--nebula-badge-text:var(--nebula-primary)}
.nebula-theme-dark{--nebula-primary:#818cf8;--nebula-primary-dark:#6366f1;--nebula-bg:#0f172a;--nebula-surface:#1e293b;--nebula-text:#e2e8f0;--nebula-muted:#94a3b8;--nebula-border:#334155;--nebula-shadow:0 1px 2px rgba(0,0,0,.4),0 12px 32px -20px rgba(0,0,0,.8);--nebula-ring:0 0 0 3px rgba(129,140,248,.28);--nebula-hero-from:#4338ca;--nebula-hero-to:#6d28d9;--nebula-badge-bg:rgba(129,140,248,.16)}
.nebula-theme-light{--nebula-primary:#4f46e5;--nebula-primary-dark:#4338ca;--nebula-bg:#f5f6fa;--nebula-surface:#ffffff;--nebula-text:#1f2937;--nebula-muted:#6b7280;--nebula-border:#e5e7eb}
*{box-sizing:border-box}
html{-webkit-text-size-adjust:100%;text-size-adjust:100%}
html,body{margin:0;padding:0}
body{min-height:100vh;min-height:100dvh;background:var(--nebula-bg);color:var(--nebula-text);font-family:system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif;font-size:15px;line-height:1.7;-webkit-font-smoothing:antialiased;overflow-wrap:break-word}
h1,h2,h3,h4,h5,h6{margin:0 0 12px;font-weight:700;line-height:1.3;letter-spacing:-.01em}
h1{font-size:32px}h2{font-size:26px}h3{font-size:21px}h4{font-size:18px}h5{font-size:16px}h6{font-size:14px;color:var(--nebula-muted)}
p{margin:0 0 12px}
a{color:var(--nebula-primary);text-decoration:none;transition:color .15s ease}
a:hover{text-decoration:underline}
small{color:var(--nebula-muted)}
ul,ol{margin:0 0 12px;padding-left:22px}
li{margin:4px 0}
hr{margin:20px 0;border:0;border-top:1px solid var(--nebula-border)}
img{max-width:100%;height:auto;border-radius:10px}
video,canvas{max-width:100%;height:auto}
pre{max-width:100%;overflow-x:auto}
input,select,textarea{width:100%;padding:10px 12px;border:1px solid var(--nebula-border);border-radius:10px;background:var(--nebula-surface);color:var(--nebula-text);font:inherit;font-size:14px;transition:border-color .15s ease,box-shadow .15s ease}
input:focus,select:focus,textarea:focus{outline:none;border-color:var(--nebula-primary);box-shadow:var(--nebula-ring)}
.nebula-page{min-height:100vh;display:flex;flex-direction:column}
.nebula-header{flex:0 0 auto;padding:16px 0;border-bottom:1px solid var(--nebula-border)}
.nebula-footer{flex:0 0 auto;padding:20px 0;border-top:1px solid var(--nebula-border);color:var(--nebula-muted);font-size:13px}
.nebula-main{flex:1 1 auto;width:100%}
.nebula-container{width:100%;max-width:1080px;margin:0 auto;padding:32px 20px}
.nebula-section{margin:20px 0}
.nebula-nav{display:flex;flex-wrap:wrap;gap:8px 18px;align-items:center}
.nebula-nav a{color:inherit;font-weight:600;font-size:14px}
.nebula-nav a:hover{color:var(--nebula-primary);text-decoration:none}
.nebula-aside{flex:0 0 auto;width:240px}
.nebula-row{display:flex;flex-wrap:wrap;gap:12px;align-items:center}
.nebula-row>*{min-width:0}
.nebula-col{display:flex;flex-direction:column;gap:12px}
.nebula-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(240px,1fr));gap:16px}
.nebula-align-center{text-align:center;justify-content:center}
.nebula-align-center .nebula-lead{margin-left:auto;margin-right:auto}
.nebula-space-between{justify-content:space-between}
.nebula-col.nebula-align-center,.nebula-form.nebula-align-center,.nebula-page.nebula-align-center,.nebula-fullscreen.nebula-align-center{align-items:center}
.nebula-grid.nebula-align-center{grid-template-columns:repeat(auto-fit,minmax(240px,320px));justify-content:center;padding:0 24px;margin-top:32px}
@keyframes nebula-fade{from{opacity:0}to{opacity:1}}
@keyframes nebula-up{from{opacity:0;transform:translateY(18px)}to{opacity:1;transform:none}}
@keyframes nebula-zoom{from{opacity:0;transform:scale(.96)}to{opacity:1;transform:none}}
.nebula-animate{animation-duration:.65s;animation-timing-function:cubic-bezier(.2,.7,.2,1);animation-fill-mode:backwards}
.nebula-animate-fade{animation-name:nebula-fade}
.nebula-animate-up{animation-name:nebula-up}
.nebula-animate-zoom{animation-name:nebula-zoom}
@media (prefers-reduced-motion:reduce){.nebula-animate{animation:none}}
.nebula-card{padding:20px;border:1px solid var(--nebula-border);border-radius:var(--nebula-radius);background:var(--nebula-surface);box-shadow:var(--nebula-shadow)}
.nebula-card.nebula-flat{border:0;border-radius:0;box-shadow:none}
.nebula-form{display:flex;flex-direction:column;gap:14px;max-width:420px}
.nebula-fullscreen{width:100%;min-height:100vh;display:flex;flex-direction:column;padding:48px 20px}
.nebula-center{width:100%;min-height:100vh;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:16px;padding:48px 20px;text-align:center}
.nebula-center-card{width:100%;min-height:100vh;display:flex;align-items:center;justify-content:center;padding:32px 20px}
.nebula-page,.nebula-fullscreen,.nebula-center,.nebula-center-card{min-height:100dvh}
.nebula-center-card>*{width:100%;max-width:420px;padding:32px;border:1px solid var(--nebula-border);border-radius:var(--nebula-radius);background:var(--nebula-surface);box-shadow:var(--nebula-shadow)}
.nebula-btn{display:inline-flex;align-items:center;justify-content:center;gap:6px;padding:9px 18px;border:1px solid var(--nebula-border);border-radius:10px;background:var(--nebula-surface);color:var(--nebula-text);font-size:14px;font-weight:600;line-height:1.4;text-decoration:none;cursor:pointer;transition:transform .15s ease,box-shadow .15s ease,background .15s ease,border-color .15s ease}
.nebula-btn:hover{transform:translateY(-1px);box-shadow:var(--nebula-shadow);text-decoration:none}
.nebula-btn:active{transform:translateY(0)}
.nebula-btn:focus-visible{outline:none;box-shadow:var(--nebula-ring)}
.nebula-btn-primary{background:var(--nebula-primary);border-color:var(--nebula-primary);color:#fff}
.nebula-btn-primary:hover{background:var(--nebula-primary-dark);border-color:var(--nebula-primary-dark)}
.nebula-btn-secondary{background:var(--nebula-muted);border-color:var(--nebula-muted);color:#fff}
.nebula-btn-success{background:#10b981;border-color:#10b981;color:#fff}
.nebula-btn-warning{background:#f59e0b;border-color:#f59e0b;color:#fff}
.nebula-btn-danger{background:#ef4444;border-color:#ef4444;color:#fff}
.nebula-btn-ghost{background:transparent;border-color:var(--nebula-border);color:inherit}
.nebula-brand{font-size:17px;font-weight:800;letter-spacing:-.02em;margin:0}
.nebula-hero{background:linear-gradient(135deg,var(--nebula-hero-from),var(--nebula-hero-to));border:0;border-radius:18px;padding:44px 36px;box-shadow:var(--nebula-shadow);color:#fff}
.nebula-hero h1,.nebula-hero h2,.nebula-hero h3,.nebula-hero h4,.nebula-hero h5,.nebula-hero h6{color:#fff}
.nebula-hero h1{font-size:34px;margin:0 0 12px}
.nebula-hero .nebula-badge{background:rgba(255,255,255,.18);color:#fff}
.nebula-hero .nebula-lead{color:rgba(255,255,255,.88)}
.nebula-hero .nebula-btn-primary{background:#fff;border-color:#fff;color:var(--nebula-hero-from)}
.nebula-hero .nebula-btn-primary:hover{background:rgba(255,255,255,.88);border-color:rgba(255,255,255,.88)}
.nebula-hero .nebula-btn-ghost{border-color:rgba(255,255,255,.55);color:#fff}
.nebula-card>.nebula-btn{margin:6px 10px 0 0}
.nebula-badge{display:inline-block;padding:4px 12px;border-radius:999px;background:var(--nebula-badge-bg);color:var(--nebula-badge-text);font-size:13px;font-weight:600;margin:0 0 16px}
.nebula-lead{max-width:620px;font-size:17px;color:var(--nebula-muted);margin:0 0 18px}
.nebula-icon{font-size:24px;line-height:1;margin:0 0 8px}
.nebula-muted{color:var(--nebula-muted);font-size:14px;margin:0}
.nebula-hover{transition:transform .18s ease,box-shadow .18s ease}
.nebula-hover:hover{transform:translateY(-4px);box-shadow:var(--nebula-shadow)}
.nebula-actions{display:flex;flex-wrap:wrap;align-items:center;gap:10px;margin:6px 0 0}
.nebula-textarea{min-height:80px;font-family:ui-monospace,SFMono-Regular,Consolas,monospace;line-height:1.5;resize:vertical}
.nebula-table{width:100%;border-collapse:collapse;font-size:13px;margin:8px 0}
.nebula-table thead th{padding:8px 12px;text-align:left;font-weight:600;color:var(--nebula-muted);background:var(--nebula-surface);border-bottom:1px solid var(--nebula-border)}
.nebula-table tbody td{padding:8px 12px;border-bottom:1px solid var(--nebula-border)}
.nebula-table td.nebula-null{color:var(--nebula-muted);font-style:italic}
.nebula-tabs{display:flex;flex-wrap:wrap;gap:6px;margin:6px 0}
.nebula-tab{padding:8px 16px;border:1px solid var(--nebula-border);border-radius:8px;background:var(--nebula-surface);color:var(--nebula-muted);font:inherit;font-size:13px;font-weight:600;line-height:1.4;cursor:pointer}
.nebula-tab-active{border-color:var(--nebula-primary);color:var(--nebula-text);box-shadow:var(--nebula-ring)}
.nebula-options{display:flex;flex-direction:column;gap:4px;margin:6px 0}
.nebula-option{padding:8px 12px;border:1px solid transparent;border-radius:8px;background:transparent;color:var(--nebula-text);font:inherit;font-size:14px;line-height:1.4;text-align:left;cursor:pointer}
.nebula-option:hover{background:var(--nebula-surface)}
.nebula-option-active,.nebula-option-active:hover{background:var(--nebula-primary);color:#fff}
.nebula-checkbox{display:inline-flex;align-items:center;gap:8px;margin:6px 0;font-size:14px;cursor:pointer;color:var(--nebula-text)}
.nebula-checkbox input{width:16px;height:16px;margin:0;padding:0;accent-color:var(--nebula-primary)}
.nebula-select{width:auto;min-width:140px}
.nebula-progress{width:100%;height:12px;border-radius:999px;background:var(--nebula-border);overflow:hidden;margin:6px 0}
.nebula-progress-bar{height:100%;background:var(--nebula-primary);border-radius:999px;transition:width .2s ease}
@media (max-width:768px){html,body{max-width:100%;overflow-x:hidden}body{font-size:15px}h1{font-size:28px}h2{font-size:23px}h3{font-size:19px}h4{font-size:17px}.nebula-container{padding:20px 16px}.nebula-header{padding:12px 0}.nebula-footer{padding:16px 0}.nebula-aside{width:100%!important}.nebula-row{flex-direction:column;align-items:stretch}.nebula-header .nebula-row,.nebula-row.nebula-space-between{flex-direction:row;align-items:center}.nebula-row>*{min-width:0}.nebula-row [style*="min-height:0"]{flex-basis:auto!important;min-height:auto!important}[style*="width:"][style*="flex:0 0 auto"]{width:100%!important;max-width:100%}.nebula-center,.nebula-fullscreen,.nebula-center-card{padding:32px 16px;padding-left:max(16px,env(safe-area-inset-left));padding-right:max(16px,env(safe-area-inset-right))}.nebula-center-card>*{padding:24px 20px}.nebula-hero{padding:28px 20px}.nebula-hero h1{font-size:28px}.nebula-card{padding:16px}.nebula-grid{gap:12px;grid-template-columns:repeat(auto-fill,minmax(min(240px,100%),1fr))}.nebula-grid.nebula-align-center{grid-template-columns:1fr;padding:0 16px;margin-top:20px}.nebula-form{max-width:100%}.nebula-btn{padding:11px 18px;min-height:44px}.nebula-tab{padding:9px 14px}.nebula-option{padding:10px 12px}.nebula-select{width:100%;min-width:0}.nebula-checkbox{padding:6px 0}input,select,textarea{font-size:16px}.nebula-table{display:block;max-width:100%;overflow-x:auto;-webkit-overflow-scrolling:touch;white-space:nowrap}}
"##;
