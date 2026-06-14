use std::io::Write;

fn bye() {
    println!("{}", "bye");
}

fn main() {
    let NAME = "test";
    let number = 5 + 2;
    let name = format!("{NAME}");
    let msg = format!("hello {NAME}");
    println!("{}", number.clone());
    println!("{}", name.clone());
    println!("{}", msg.clone());
    bye();
}
