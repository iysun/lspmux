//! 集成测试用：stdin 里的 `messy` 换成 `tidy`。

fn main() {
    let mut buf = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf).expect("stdin");
    print!("{}", buf.replace("messy", "tidy"));
}
