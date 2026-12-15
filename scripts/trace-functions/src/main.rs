//! 对离线源码副本按 Rust 语法插入作用域。源文件的行号不变。
use std::{env, fs, path::Path};
use syn::{
    spanned::Spanned,
    visit::{self, Visit},
    Block, Signature,
};

// 只采集白名单里的标量，不打印 self、任意结构、原始报文或画面。
fn scalar(ty: &syn::Type) -> bool {
    let syn::Type::Path(path) = ty else {
        return false;
    };
    path.path.segments.last().is_some_and(|s| {
        matches!(
            s.ident.to_string().as_str(),
            "bool"
                | "Time"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i32"
                | "i64"
                | "f32"
                | "f64"
        )
    })
}
// Instant 的差值是本次运行的墙钟开销。进出时间照记，避免把它混入算法返回值。
fn reads_wall_clock(sig: &Signature) -> bool {
    sig.inputs.iter().any(|arg| {
        let syn::FnArg::Typed(p) = arg else {
            return false;
        };
        let syn::Type::Path(path) = &*p.ty else {
            return false;
        };
        path.path
            .segments
            .last()
            .is_some_and(|s| s.ident == "Instant")
    })
}

fn inputs(sig: &Signature) -> String {
    let mut args = Vec::new();
    for item in &sig.inputs {
        let syn::FnArg::Typed(p) = item else { continue };
        let syn::Pat::Ident(var) = &*p.pat else {
            continue;
        };
        if scalar(&p.ty) && p.attrs.is_empty() && !var.ident.to_string().starts_with("r#") {
            args.push(format!("{0}={{{0}:?}}", var.ident));
        }
    }
    args.join(" ")
}

#[derive(Default)]
struct Returns(Vec<std::ops::Range<usize>>);
impl<'a> Visit<'a> for Returns {
    fn visit_expr_return(&mut self, expr: &'a syn::ExprReturn) {
        if let Some(out) = &expr.expr {
            self.0.push(out.span().byte_range());
        }
    }
    fn visit_item(&mut self, _: &'a syn::Item) {}
    fn visit_expr_closure(&mut self, _: &'a syn::ExprClosure) {}
    fn visit_expr_async(&mut self, _: &'a syn::ExprAsync) {}
}

struct Function {
    at: usize,
    line: usize,
    name: String,
    active: bool,
    args: String,
    output: Returns,
}
#[derive(Default)]
struct Functions(Vec<Function>);
impl Functions {
    fn add(&mut self, s: &Signature, b: &Block) {
        let active = s.constness.is_none() && s.asyncness.is_none();
        let mut output = Returns::default();
        if active
            && !reads_wall_clock(s)
            && matches!(&s.output, syn::ReturnType::Type(_, ty) if scalar(ty))
        {
            output.visit_block(b);
            if let Some(syn::Stmt::Expr(expr, None)) = b.stmts.last() {
                if !matches!(expr, syn::Expr::Return(_) | syn::Expr::Loop(_)) {
                    output.0.push(expr.span().byte_range());
                }
            }
        }
        let open = b.brace_token.span.open();
        self.0.push(Function {
            at: open.byte_range().end,
            line: open.start().line,
            name: s.ident.to_string(),
            active,
            args: inputs(s),
            output,
        });
    }
}
impl<'a> Visit<'a> for Functions {
    fn visit_item_fn(&mut self, f: &'a syn::ItemFn) {
        self.add(&f.sig, &f.block);
        visit::visit_item_fn(self, f);
    }
    fn visit_impl_item_fn(&mut self, f: &'a syn::ImplItemFn) {
        self.add(&f.sig, &f.block);
        visit::visit_impl_item_fn(self, f);
    }
    fn visit_trait_item_fn(&mut self, f: &'a syn::TraitItemFn) {
        if let Some(b) = &f.default {
            self.add(&f.sig, b);
        }
        visit::visit_trait_item_fn(self, f);
    }
    fn visit_item_mod(&mut self, m: &'a syn::ItemMod) {
        if !m.ident.to_string().ends_with("tests") {
            visit::visit_item_mod(self, m)
        }
    }
}

fn inject(src: &str, prefix: &str, file: &str, report: &mut String) -> syn::Result<String> {
    let mut items = Functions::default();
    items.visit_file(&syn::parse_file(src)?);
    let mut dest = String::new();
    let mut last = 0;
    let mut edits = Vec::new();
    for Function {
        at,
        line,
        name,
        active,
        args,
        output,
    } in items.0
    {
        let label = format!("{file}:{line}::{name}");
        report.push_str(&format!(
            "{label},{}\n",
            if active { "scope" } else { "const_or_async" }
        ));
        if !active {
            continue;
        }
        let call = if args.is_empty() {
            format!("{prefix}::trace::network::call({label:?})")
        } else {
            format!("{prefix}::trace::network::enter({label:?},{prefix}::trace::network::Key::None,||format!({args:?}))")
        };
        edits.push((at, format!(" let _pd_trace_call = {call}; ")));
        for range in output.0 {
            edits.push((range.start, "_pd_trace_call.returning(".to_owned()));
            edits.push((range.end, ")".to_owned()));
        }
    }
    edits.sort_by_key(|edit| edit.0);
    for (at, text) in edits {
        dest.push_str(&src[last..at]);
        dest.push_str(&text);
        last = at;
    }
    dest.push_str(&src[last..]);
    Ok(dest)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut report = String::from("function,instrumentation\n");
    if !Path::new(".trace-copy").exists() || Path::new(".git").exists() {
        return Err("只允许处理独立仿真副本".into());
    }
    for path in env::args().skip(1) {
        let prefix = if path.starts_with("crates/core/") {
            "crate"
        } else {
            "peerdesk_core"
        };
        let src = fs::read_to_string(&path)?;
        let edited = inject(&src, prefix, &path, &mut report)?;
        fs::write(path, edited)?;
    }
    fs::write("functions.csv", report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scopes_cover_early_return_trait_defaults_and_methods_without_moving_lines() {
        let src="// 中文\nconst fn f(){}\nfn g(){return;} trait T{fn a(){} fn b();}\nimpl T for X{fn b(){}}";
        let mut manifest = String::new();
        let edited = inject(src, "crate", "core.rs", &mut manifest).unwrap();
        assert_eq!(edited.lines().count(), src.lines().count());
        assert_eq!(edited.matches("::call(").count(), 3);
        assert!(edited.contains("const fn f(){}"));
        assert!(manifest.contains("core.rs:2::f,const_or_async"));
        assert!(syn::parse_file(&edited).is_ok());
    }
}

#[test]
fn scalar_returns_are_evaluated_once_and_do_not_capture_the_closure() {
    let src="fn f(bytes:&[u8],seq:u32)->bool{let _=||{return 0;};if seq==0{return false;} bytes.is_empty()}";
    let edited = inject(src, "crate", "f.rs", &mut String::new()).unwrap();
    assert_eq!(edited.matches(".returning(").count(), 2);
    assert_eq!(edited.matches("bytes.is_empty()").count(), 1);
    assert!(!edited.contains("bytes="));
    assert!(edited.contains("seq={seq:?}"));
    assert!(syn::parse_file(&edited).is_ok());
}

#[test]
fn system_clock_is_timed_but_its_output_is_not_a_simulation_fact() {
    let src = "fn elapsed(start:Instant)->u64{start.elapsed().as_micros() as u64}";
    let edited = inject(src, "crate", "clock.rs", &mut String::new()).unwrap();
    assert!(edited.contains("::call("));
    assert!(!edited.contains(".returning("));
}
