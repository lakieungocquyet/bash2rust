// use tree_sitter::Parser;

// fn print_tree(node: tree_sitter::Node, source: &str, depth: usize) {
//     let text = node
//         .utf8_text(source.as_bytes())
//         .unwrap_or("")
//         .replace('\n', "\\n");

//     // println!(
//     //     "{}{} => {}",
//     //     " ".repeat(depth * 2),
//     //     node.kind(),
//     //     text
//     // );

//     println!(
//         "{} {}",
//         node.kind(),
//         text
//     );
    

//     let mut cursor = node.walk();

//     for child in node.children(&mut cursor) {
//         print_tree(child, source, depth + 1);
//     }
// }

// fn main() -> Result<(), Box<dyn std::error::Error>> {
//     let source = std::fs::read_to_string("/home/lknq/bash_parser/test.sh")?;

//     let mut parser = Parser::new();

//     parser.set_language(&tree_sitter_bash::LANGUAGE.into())?;

//     let tree = parser
//         .parse(&source, None)
//         .ok_or("parse failed")?;

//     println!("=== S-Expression ===");
//     println!("{}", tree.root_node().to_sexp());

//     println!("\n=== Full AST ===");
//     print_tree(tree.root_node(), &source, 0);

//     Ok(())
// }

use tree_sitter::Parser;

// ─── Intermediate Representation ───────────────────────────────────────────

fn check_syntax(path: &str) -> Result<(), String> {
    // Tầng 1: bash -n — check cú pháp
    let output = std::process::Command::new("bash")
        .arg("-n")
        .arg(path)
        .output()
        .map_err(|e| format!("Không tìm thấy bash: {}", e))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("❌ Bash syntax error:\n{}", err));
    }

    // Tầng 2: shellcheck — check ngữ nghĩa (nếu có cài)
    let sc = std::process::Command::new("shellcheck")
        .arg("--severity=warning")
        .arg(path)
        .output();

    match sc {
        Ok(out) if !out.status.success() => {
            let err = String::from_utf8_lossy(&out.stdout);
            return Err(format!("❌ Shellcheck warning:\n{}", err));
        }
        Err(_) => eprintln!("⚠️  shellcheck không có — bỏ qua tầng 2"),
        _ => {}
    }

    eprintln!("✅ Syntax OK");
    Ok(())
}

#[derive(Debug, Clone)]
enum Expr {
    StringLit(String), // chuỗi ký tự: "hello", "ref.fa"
    Var(String), // biến bash: $NAME → lưu tên biến "NAME"
    CommandSub(Box<Stmt>), // $(...) hoặc `...`
                           // command substitution: $(ls) or `ls` → lưu lệnh bên trong
                           // Box vì Stmt chứa Expr, Expr chứa Stmt → đệ quy → cần Box để tránh vòng lặp vô hạn kích thước
    Arithmetic(String), // phép tính: $((5 + 2)) → lưu chuỗi "5 + 2"
}

#[derive(Debug, Clone)]
enum Stmt {
    /// echo "hello $NAME"
    Command {
        name: String, // tên lệnh: "echo", "bwa", "ls"
        args: Vec<Expr>, // danh sách arguments: ["hello", $NAME]
    },
    /// NAME=value
    VarAssign {
        name: String, // tên biến: "NAME"
        value: Expr, // giá trị gán: StringLit("test"), Var("OTHER"), Arithmetic("5+2")
    },
    /// function foo() { ... }
    FnDef {
        name: String, // tên hàm: "hello", "bye"
        body: Vec<Stmt>, // danh sách lệnh bên trong hàm
    },
    /// if condition; then ... [else ...] fi
    If {
        condition: Box<Stmt>, // điều kiện: [ -f file ] hay lệnh bất kỳ
                              // Box vì Stmt không thể chứa chính nó trực tiếp
        then_branch: Vec<Stmt>, // các lệnh trong then
        else_branch: Option<Vec<Stmt>>, // các lệnh trong else — Option vì có thể không có else
    },
    /// for x in list; do ... done
    ForIn {
        var: String, // tên biến lặp: "x", "file"
        items: Vec<Expr>, // danh sách giá trị: ["a.txt", "b.txt"]
        body: Vec<Stmt>, // các lệnh bên trong vòng lặp
    },
    /// while condition; do ... done
    While {
        condition: Box<Stmt>, // điều kiện lặp — Box vì lý do tương tự If
        body: Vec<Stmt>, // các lệnh bên trong vòng lặp
    },
    /// cmd1 | cmd2
    Pipeline(Vec<Stmt>), // danh sách lệnh nối pipe: [cmd1, cmd2, cmd3] 
    /// cmd > file  /  cmd >> file  /  cmd < file
    Redirect {
        cmd: Box<Stmt>, // lệnh cần redirect — Box vì chứa Stmt đệ quy
        kind: RedirectKind, // loại redirect: Out(>), Append(>>), In(<)
        target: String, // file đích hoặc nguồn: "output.txt"
    },
    /// return / exit
    Return(Option<i32>), // exit code — Option vì có thể không có số: return vs return 0
    /// Raw comment – dropped in output
    Comment, // dòng #... — không sinh code, bỏ qua khi codegen
}

#[derive(Debug, Clone)]
enum RedirectKind {
    Out,    // >
    Append, // >>
    In,     // <
}

// ─── Parser: AST node → IR ──────────────────────────────────────────────────

// Transpiler giữ reference đến source code gốc
// 'a là lifetime — đảm bảo source sống ít nhất bằng Transpiler
struct Transpiler<'a> {
    source: &'a [u8], // nội dung file bash dạng bytes (dùng bytes thay vì String vì tree-sitter làm việc với bytes)
}

impl<'a> Transpiler<'a> {
    // Lấy text của một node từ source gốc
    // tree-sitter không lưu text trong node, chỉ lưu vị trí byte → cần cắt từ source
    fn text(&self, node: tree_sitter::Node) -> String {
        node
        .utf8_text(self.source) // cắt đoạn bytes tương ứng với node, parse thành UTF-8
        .unwrap_or("") // nếu lỗi encoding → dùng chuỗi rỗng
        .to_string() // chuyển &str → String (owned)
    }

    // Lấy node con theo tên field
    // Node<'a> — lifetime 'a để Rust biết node trả về sống cùng thời gian với source
    fn child_by_field(&self, node: tree_sitter::Node<'a>, field: &str) -> Option<tree_sitter::Node<'a>> {
        node.child_by_field_name(field) // tìm node con có field name tương ứng, trả về Option
    }

    // Chuyển một AST node thành Expr (biểu thức có giá trị)
    fn parse_expr(&self, node: tree_sitter::Node) -> Expr {
        match node.kind() { // kind() trả về loại node: "string", "expansion", ...
            // Các loại chuỗi ký tự
            "string" | "raw_string" | "ansi_c_string" => {
                Expr::StringLit(self.text(node)) // lấy text nguyên xi: "hello", 'world', $'...'
            }
            "simple_expansion" | "expansion" => {
                // simple_expansion: $VAR
                // expansion: ${VAR} hoặc ${VAR:-default}
                let inner = node
                    .named_child(0) // lấy node con đầu tiên (tên biến)
                    .map(|n| self.text(n)) // lấy text của nó
                    .unwrap_or_default(); // nếu không có → chuỗi rỗng
                Expr::Var(inner) // tạo Expr::Var chứa tên biến
            }
            "command_substitution" => {
                // $(...) hoặc `...` — chạy lệnh lấy output
                let inner = node
                    .named_child(0) // lấy node lệnh bên trong $(...)
                    .map(|n| self.parse_stmt(n)); // parse thành Stmt
                if let Some(stmt) = inner {
                    Expr::CommandSub(Box::new(stmt)) // wrap trong Box vì Expr chứa Stmt đệ quy
                } else {
                    Expr::StringLit("".into()) // $() rỗng → chuỗi rỗng
                }
            }

            "arithmetic_expansion" => {
                // $((5 + 2)) — phép tính số học
                let inner = node.utf8_text(self.source).unwrap_or(""); // lấy toàn bộ text: "$(( 5 + 2 ))"
                let expr = inner
                    .trim_start_matches("$((") // bỏ "(( " ở đầu
                    .trim_end_matches("))"); // bỏ " ))" ở cuối → còn lại "5 + 2"
                Expr::Arithmetic(expr.trim().to_string()) // bỏ khoảng trắng thừa, tạo Arithmetic
            }

            // Mọi thứ khác (word, số, path...) → coi là string literal
            _ => Expr::StringLit(self.text(node)),
        }
    }

    // Lấy danh sách arguments của một command node
    fn parse_args(&self, node: tree_sitter::Node) -> Vec<Expr> {
        let mut cursor = node.walk(); // cursor để duyệt children
        let mut args = Vec::new();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "command_name" => {} // bỏ qua — tên lệnh đã được xử lý riêng trong parse_stmt
                "word" | "string" | "raw_string" | "simple_expansion" | "expansion"
                | "command_substitution" | "concatenation" => {
                    args.push(self.parse_expr(child)); // parse thành Expr rồi thêm vào danh sách
                }
                
                _ => {} // bỏ qua các node khác: ";", "&", newline...
            }
        }
        args
    }

    // Lấy danh sách Stmt bên trong một block { ... } hoặc do...done
    fn parse_compound_stmts(&self, node: tree_sitter::Node) -> Vec<Stmt> {
        let mut cursor = node.walk();
        let mut stmts = Vec::new();
        for child in node.children(&mut cursor) {
            match child.kind() {
                // Bỏ qua các keyword và dấu ngoặc — chúng là cú pháp, không phải lệnh
                "{" | "}" | "do" | "done" | "then" | "fi" | "else" | "elif" => {}
                // Mọi named node còn lại → parse thành Stmt
                _ if child.is_named() => stmts.push(self.parse_stmt(child)),
                _ => {} // bỏ qua anonymous node (dấu câu, newline...)
            }
        }
        stmts
    }

    // Chuyển một AST node thành Stmt (câu lệnh thực hiện hành động)
    // Đây là hàm trung tâm của toàn bộ parser
    fn parse_stmt(&self, node: tree_sitter::Node) -> Stmt {
        match node.kind() {
            "comment" => Stmt::Comment, // dòng #... → bỏ qua khi codegen

            "variable_assignment" => {
                // NAME=value
                // Thử lấy node tên biến theo 3 cách (fallback dần)
                let name_node = self.child_by_field(node, "name") // cách 1: field "name"
                    .or_else(|| node.child_by_field_name("name")) // cách 2: field name trực tiếp
                    .or_else(|| node.named_child(0)); // cách 3: node con đầu tiên
                let value_node = self.child_by_field(node, "value") // tương tự cho value
                    .or_else(|| node.child_by_field_name("value"))
                    .or_else(|| node.named_child(1)); // node con thứ 2

                let name = name_node.map(|n| self.text(n)).unwrap_or_default();
                let value = value_node
                    .map(|n| self.parse_expr(n)) // parse giá trị thành Expr
                    .unwrap_or(Expr::StringLit("".into())); // nếu không có value → chuỗi rỗng
                Stmt::VarAssign { name, value }
            }

            "command" => {
                // Lấy tên lệnh từ node con "command_name"
                let name_node = node.child_by_field_name("name")
                    .or_else(|| {
                        // fallback: tìm node con có kind là "command_name"
                        let mut c = node.walk();
                        node.children(&mut c).find(|ch| ch.kind() == "command_name")
                    });
                let name = name_node
                    .and_then(|n| n.named_child(0).or(Some(n))) // lấy node con của command_name (word thực sự)
                    .map(|n| self.text(n))
                    .unwrap_or_default();
                let args = self.parse_args(node); // lấy tất cả arguments
                Stmt::Command { name, args }
            }

            "function_definition" => {
                let fname = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n))
                    .unwrap_or_else(|| {
                        // fallback: first word child
                        let mut c = node.walk();
                        node.children(&mut c)
                            .find(|ch| ch.kind() == "word")
                            .map(|n| self.text(n))
                            .unwrap_or_default()
                    });
                let body_node = node.child_by_field_name("body")
                    .or_else(|| {
                        let mut c = node.walk();
                        node.children(&mut c).find(|ch| ch.kind() == "compound_statement")
                    });
                let body = body_node
                    .map(|n| self.parse_compound_stmts(n))
                    .unwrap_or_default();
                Stmt::FnDef { name: fname, body }
            }

            "if_statement" => {
                let condition = node
                    .child_by_field_name("condition")
                    .or_else(|| node.named_child(0))
                    .map(|n| Box::new(self.parse_stmt(n)))
                    .unwrap_or_else(|| Box::new(Stmt::Comment));

                let then_node = node.child_by_field_name("body")
                    .or_else(|| {
                        let mut c = node.walk();
                        node.children(&mut c).find(|ch| ch.kind() == "then")
                    });
                let then_branch = then_node
                    .map(|n| self.parse_compound_stmts(n))
                    .unwrap_or_default();

                let else_branch = node.child_by_field_name("alternative").map(|n| {
                    self.parse_compound_stmts(n)
                });

                Stmt::If { condition, then_branch, else_branch }
            }

            "for_statement" => {
                let var = node
                    .child_by_field_name("variable")
                    .map(|n| self.text(n))
                    .unwrap_or_default();
                let items: Vec<Expr> = node
                    .child_by_field_name("value")
                    .map(|n| {
                        let mut c = n.walk();
                        n.children(&mut c)
                            .filter(|ch| ch.is_named())
                            .map(|ch| self.parse_expr(ch))
                            .collect()
                    })
                    .unwrap_or_default();
                let body = node
                    .child_by_field_name("body")
                    .map(|n| self.parse_compound_stmts(n))
                    .unwrap_or_default();
                Stmt::ForIn { var, items, body }
            }

            "while_statement" => {
                let condition = node
                    .child_by_field_name("condition")
                    .or_else(|| node.named_child(0))
                    .map(|n| Box::new(self.parse_stmt(n)))
                    .unwrap_or_else(|| Box::new(Stmt::Comment));
                let body = node
                    .child_by_field_name("body")
                    .map(|n| self.parse_compound_stmts(n))
                    .unwrap_or_default();
                Stmt::While { condition, body }
            }

            "pipeline" => {
                let mut c = node.walk();
                let parts = node
                    .children(&mut c)
                    .filter(|ch| ch.is_named())
                    .map(|ch| self.parse_stmt(ch))
                    .collect();
                Stmt::Pipeline(parts)
            }

            "redirected_statement" => {
                let cmd = node
                    .child_by_field_name("body")
                    .or_else(|| node.named_child(0))
                    .map(|n| Box::new(self.parse_stmt(n)))
                    .unwrap_or_else(|| Box::new(Stmt::Comment));
                let redirect_node = node.child_by_field_name("redirect")
                    .or_else(|| {
                        let mut c = node.walk();
                        node.children(&mut c)
                            .find(|ch| matches!(ch.kind(), "file_redirect" | "heredoc_redirect"))
                    });
                if let Some(r) = redirect_node {
                    let op = r.child_by_field_name("operator")
                        .map(|n| self.text(n))
                        .unwrap_or_default();
                    let kind = match op.as_str() {
                        ">>" => RedirectKind::Append,
                        "<" => RedirectKind::In,
                        _ => RedirectKind::Out,
                    };
                    let target = r.child_by_field_name("destination")
                        .map(|n| self.text(n))
                        .unwrap_or_default();
                    Stmt::Redirect { cmd, kind, target }
                } else {
                    *cmd
                }
            }

            // compound_statement bọc nhiều lệnh
            "compound_statement" | "subshell" => {
                // flatten thành nhiều stmt – wrap tạm bằng FnDef ẩn danh
                let stmts = self.parse_compound_stmts(node);
                if stmts.len() == 1 {
                    stmts.into_iter().next().unwrap()
                } else {
                    Stmt::FnDef { name: "__block__".into(), body: stmts }
                }
            }
            
            // program / list / ... – duyệt children
            _ => {
                let mut c = node.walk();
                let children: Vec<Stmt> = node
                    .children(&mut c)
                    .filter(|ch| ch.is_named())
                    .map(|ch| self.parse_stmt(ch))
                    .collect();
                if children.len() == 1 {
                    children.into_iter().next().unwrap()
                } else {
                    Stmt::FnDef { name: "__block__".into(), body: children }
                }
            }
        }
    }

    fn parse_program(&self, root: tree_sitter::Node) -> Vec<Stmt> {
        let mut cursor = root.walk();
        root.children(&mut cursor)
            .filter(|ch| ch.is_named())
            .map(|ch| self.parse_stmt(ch))
            .collect()
    }
}

// ─── Codegen: IR → Rust source ──────────────────────────────────────────────

struct Codegen {
    indent: usize,
    defined_fns: std::collections::HashSet<String>, // ← thêm vào

}

impl Codegen {
    fn new() -> Self { Self { 
        indent: 0, 
        defined_fns: std::collections::HashSet::new(),
    } }

    fn pad(&self) -> String { "    ".repeat(self.indent) }

    fn expr_to_rust(&self, expr: &Expr) -> String {
        match expr {
            Expr::StringLit(s) => {
                // Remove surrounding quotes if present
                let inner = s.trim_matches('"').trim_matches('\'');
                // Check if it contains variable expansions like $VAR
                if inner.contains('$') {
                    // Convert $VAR to {var} for format!
                    let converted = Self::convert_bash_string(inner);
                    format!("format!(\"{}\")", converted)
                } else {
                    format!("\"{}\"", inner)
                }
            }
            Expr::Var(name) => format!("{}.clone()", name),
            Expr::CommandSub(stmt) => {
                format!("/* $({}) */ String::new()", self.stmt_to_comment(stmt))
            }
            Expr::Arithmetic(expr) => expr.clone(),
        }
    }

    fn convert_bash_string(s: &str) -> String {
        // $VAR → {var}, ${VAR} → {var}
        let mut result = String::new();
        let mut chars = s.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '$' {
                if chars.peek() == Some(&'{') {
                    chars.next(); // skip {
                    let var: String = chars.by_ref().take_while(|&c| c != '}').collect();
                    result.push('{');
                    result.push_str(&var);
                    result.push('}');
                } else {
                    let var: String = chars.by_ref()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !var.is_empty() {
                        result.push('{');
                        result.push_str(&var);
                        result.push('}');
                    } else {
                        result.push('$');
                    }
                }
            } else {
                result.push(ch);
            }
        }
        result
    }

    fn stmt_to_comment(&self, stmt: &Stmt) -> String {
        format!("{:?}", stmt).chars().take(40).collect()
    }

    fn generate_command(&self, name: &str, args: &[Expr]) -> String {
        if self.defined_fns.contains(name) {
        return format!("{}{}();", self.pad(), name);
    }
        let pad = self.pad();

        // Special-case builtins
        match name {
            "echo" => {
                let parts: Vec<String> = args.iter().map(|a| self.expr_to_rust(a)).collect();
                if parts.is_empty() {
                    return format!("{}println!();", pad);
                }
                // Check if args are string literals or vars
                let fmt_args = parts.join(", ");
                let first = parts.first().cloned().unwrap_or_default();
                if parts.len() == 1 {
                    if first.starts_with("format!(") {
                        return format!("{}println!({});", pad, &first[7..first.len()-1]);
                    }
                    return format!("{}println!(\"{{}}\", {});", pad, first);
                }
                return format!("{}println!(\"{{}}\", {});", pad, fmt_args);
            }
            "cd" => {
                let dir = args.first()
                    .map(|a| self.expr_to_rust(a))
                    .unwrap_or_else(|| "std::env::var(\"HOME\").unwrap_or_default()".into());
                return format!("{}std::env::set_current_dir({}).expect(\"cd failed\");", pad, dir);
            }
            "exit" => {
                let code = args.first()
                    .map(|a| self.expr_to_rust(a))
                    .unwrap_or_else(|| "\"0\"".into());
                return format!("{}std::process::exit({}.parse().unwrap_or(0));", pad, code);
            }
            "export" => {
                if let Some(Expr::StringLit(s) | Expr::Var(s)) = args.first() {
                    if let Some((k, v)) = s.split_once('=') {
                        return format!("{}std::env::set_var(\"{}\", \"{}\");", pad, k, v);
                    }
                }
                return format!("{}// export {:?}", pad, args);
            }
            "mkdir" => {
                let dir = args.last()
                    .map(|a| self.expr_to_rust(a))
                    .unwrap_or_else(|| "\"dir\"".into());
                let p = if args.iter().any(|a| matches!(a, Expr::StringLit(s) if s == "-p")) {
                    "create_dir_all"
                } else {
                    "create_dir"
                };
                return format!("{}std::fs::{}({}).expect(\"mkdir failed\");", pad, p, dir);
            }
            _ => {}
        }

        // Generic: use std::process::Command
        let arg_strings: Vec<String> = args.iter().map(|a| {
            match a {
                Expr::StringLit(s) => format!(".arg({})", self.expr_to_rust(a)),
                _ => format!(".arg({})", self.expr_to_rust(a)),
            }
        }).collect();

        format!(
            "{pad}std::process::Command::new(\"{name}\")\n{pad}    {args}\n{pad}    .status().expect(\"{name} failed\");",
            pad = pad,
            name = name,
            args = arg_strings.join(&format!("\n{}    ", pad)),
        )
    }

    fn gen_stmts(&mut self, stmts: &[Stmt]) -> String {
        stmts.iter()
            .map(|s| self.gen_stmt(s))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn gen_stmt(&mut self, stmt: &Stmt) -> String {
        let pad = self.pad();
        match stmt {
            Stmt::Comment => String::new(),

            Stmt::VarAssign { name, value } => {
                let val = self.expr_to_rust(value);
                format!("{}let {} = {};", pad, name, val)
            }

            Stmt::Command { name, args } => self.generate_command(name, args),

            Stmt::FnDef { name, body } => {
                self.defined_fns.insert(name.clone());
                if name == "__block__" {
                    return self.gen_stmts(body);
                }
                self.indent += 1;
                let body_code = self.gen_stmts(body);
                self.indent -= 1;
                format!("{}fn {}() {{\n{}\n{}}}", pad, name, body_code, pad)
            }

            Stmt::If { condition, then_branch, else_branch } => {
                let cond = self.gen_condition(condition);
                self.indent += 1;
                let then_code = self.gen_stmts(then_branch);
                let else_code = else_branch.as_ref().map(|b| self.gen_stmts(b));
                self.indent -= 1;

                if let Some(el) = else_code {
                    format!("{pad}if {cond} {{\n{then}\n{pad}}} else {{\n{el}\n{pad}}}",
                        pad = pad, cond = cond, then = then_code, el = el)
                } else {
                    format!("{pad}if {cond} {{\n{then}\n{pad}}}",
                        pad = pad, cond = cond, then = then_code)
                }
            }

            Stmt::ForIn { var, items, body } => {
                let items_str = items.iter()
                    .map(|i| self.expr_to_rust(i))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.indent += 1;
                let body_code = self.gen_stmts(body);
                self.indent -= 1;
                format!("{pad}for {var} in [{items}] {{\n{body}\n{pad}}}",
                    pad = pad, var = var,
                    items = items_str, body = body_code)
            }

            Stmt::While { condition, body } => {
                let cond = self.gen_condition(condition);
                self.indent += 1;
                let body_code = self.gen_stmts(body);
                self.indent -= 1;
                format!("{pad}while {cond} {{\n{body}\n{pad}}}",
                    pad = pad, cond = cond, body = body_code)
            }

            Stmt::Pipeline(parts) => {
                // cmd1 | cmd2 → spawn cmd1 với stdout piped vào stdin cmd2
                if parts.len() == 2 {
                    let left = self.gen_pipeline_part(&parts[0]);
                    let right = self.gen_pipeline_part(&parts[1]);
                    format!(
                        "{pad}// pipeline\n\
                         {pad}let _left = {left}\n\
                         {pad}    .stdout(std::process::Stdio::piped())\n\
                         {pad}    .spawn().expect(\"spawn failed\");\n\
                         {pad}{right}\n\
                         {pad}    .stdin(_left.stdout.unwrap())\n\
                         {pad}    .status().expect(\"pipeline failed\");",
                        pad = pad, left = left, right = right
                    )
                } else {
                    format!("{}// complex pipeline – manual wiring needed", pad)
                }
            }

            Stmt::Redirect { cmd, kind, target } => {
                let (open_mode, trait_name) = match kind {
                    RedirectKind::Out    => ("create", "write_all"),
                    RedirectKind::Append => ("append", "write_all"),
                    RedirectKind::In     => ("open",   "read_to_string"),
                };
                let cmd_code = self.gen_pipeline_part(cmd);
                match kind {
                    RedirectKind::Out | RedirectKind::Append => {
                        format!(
                            "{pad}let _output = {cmd}\n\
                             {pad}    .output().expect(\"command failed\");\n\
                             {pad}std::fs::OpenOptions::new().{mode}(true).write(true)\n\
                             {pad}    .open(\"{target}\").expect(\"open failed\")\n\
                             {pad}    .write_all(&_output.stdout).expect(\"write failed\");",
                            pad = pad, cmd = cmd_code,
                            mode = open_mode, target = target
                        )
                    }
                    RedirectKind::In => {
                        format!(
                            "{pad}let _input = std::fs::read_to_string(\"{target}\").expect(\"read failed\");\n\
                             {pad}{cmd}\n\
                             {pad}    .stdin(std::process::Stdio::piped())\n\
                             {pad}    .status().expect(\"failed\");",
                            pad = pad, target = target, cmd = cmd_code
                        )
                    }
                }
            }

            Stmt::Return(code) => {
                match code {
                    Some(0) | None => format!("{}return;", pad),
                    Some(n)        => format!("{}return; // exit code {}", pad, n),
                }
            }
        }
    }

    fn gen_pipeline_part(&mut self, stmt: &Stmt) -> String {
        match stmt {
            Stmt::Command { name, args } => {
                let arg_strings: Vec<String> = args.iter()
                    .map(|a| format!(".arg({})", self.expr_to_rust(a)))
                    .collect();
                format!("std::process::Command::new(\"{}\")\n    {}",
                    name,
                    arg_strings.join("\n    "))
            }
            _ => "std::process::Command::new(\"sh\")".into(),
        }
    }

    fn gen_condition(&mut self, stmt: &Stmt) -> String {
        match stmt {
            Stmt::Command { name, args } => {
                match name.as_str() {
                    "[" | "[[" | "test" => {
                        // Best-effort: map common test expressions
                        self.map_test_expr(args)
                    }
                    _ => {
                        // Treat as process exit-success check
                        let arg_strings: Vec<String> = args.iter()
                            .map(|a| format!(".arg({})", self.expr_to_rust(a)))
                            .collect();
                        format!("std::process::Command::new(\"{}\")\n    {}\n    .status().map(|s| s.success()).unwrap_or(false)",
                            name,
                            arg_strings.join("\n    "))
                    }
                }
            }
            _ => "true /* TODO */".into(),
        }
    }

    fn map_test_expr(&self, args: &[Expr]) -> String {
        let strs: Vec<&str> = args.iter().filter_map(|a| {
            if let Expr::StringLit(s) = a { Some(s.as_str()) } else { None }
        }).collect();

        match strs.as_slice() {
            ["-f", path] => format!("std::path::Path::new({}).is_file()", self.expr_to_rust(&Expr::StringLit(path.to_string()))),
            ["-d", path] => format!("std::path::Path::new({}).is_dir()", self.expr_to_rust(&Expr::StringLit(path.to_string()))),
            ["-e", path] => format!("std::path::Path::new({}).exists()", self.expr_to_rust(&Expr::StringLit(path.to_string()))),
            ["-z", s]    => format!("{}.is_empty()", self.expr_to_rust(&Expr::Var(s.to_string()))),
            ["-n", s]    => format!("!{}.is_empty()", self.expr_to_rust(&Expr::Var(s.to_string()))),
            [a, "=", b] | [a, "==", b] => format!("{} == {}", self.expr_to_rust(&Expr::StringLit(a.to_string())), self.expr_to_rust(&Expr::StringLit(b.to_string()))),
            [a, "!=", b] => format!("{} != {}", self.expr_to_rust(&Expr::StringLit(a.to_string())), self.expr_to_rust(&Expr::StringLit(b.to_string()))),
            [a, "-eq", b] => format!("{} == {}", a, b),
            [a, "-ne", b] => format!("{} != {}", a, b),
            [a, "-lt", b] => format!("{} < {}", a, b),
            [a, "-le", b] => format!("{} <= {}", a, b),
            [a, "-gt", b] => format!("{} > {}", a, b),
            [a, "-ge", b] => format!("{} >= {}", a, b),
            _ => format!("true /* [ {} ] */", strs.join(" ")),
        }
    }

    fn generate(&mut self, stmts: &[Stmt]) -> String {
        // Tách top-level: functions vs statements
        let mut fns: Vec<&Stmt> = Vec::new();
        let mut main_stmts: Vec<&Stmt> = Vec::new();

        for s in stmts {
            match s {
                Stmt::Comment => {}
                Stmt::FnDef { .. } => fns.push(s),
                _ => main_stmts.push(s),
            }
        }

        let mut output = String::new();
        output.push_str("use std::io::Write;\n\n");

        // Functions
        for f in &fns {
            output.push_str(&self.gen_stmt(f));
            output.push_str("\n\n");
        }

        // main
        output.push_str("fn main() {\n");
        self.indent = 1;
        for s in &main_stmts {
            let line = self.gen_stmt(s);
            if !line.is_empty() {
                output.push_str(&line);
                output.push('\n');
            }
        }
        self.indent = 0;
        output.push_str("}\n");

        output
    }
}

// ─── Entry point ────────────────────────────────────────────────────────────

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).map(String::as_str).unwrap_or("test.sh");


    if let Err(e) = check_syntax(path) {
        eprintln!("{}", e);
        std::process::exit(1);
    }

    let source = std::fs::read_to_string(path)?;

    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_bash::language())?;
    let tree = parser.parse(&source, None).ok_or("parse failed")?;

    let transpiler = Transpiler { source: source.as_bytes() };
    let ir = transpiler.parse_program(tree.root_node());

    let mut codegen = Codegen::new();
    let rust_code = codegen.generate(&ir);

    // Output to stdout hoặc file nếu có arg thứ 2
    if let Some(out_path) = args.get(2) {
        std::fs::write(out_path, &rust_code)?;
        eprintln!("Written to {}", out_path);
    } else {
        print!("{}", rust_code);
    }

    Ok(())
}