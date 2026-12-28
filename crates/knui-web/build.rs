fn main() {
    // libcef.so and its files are beside the program.
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
}
