// 程序由受信任的本地编译器生成，读取完毕即校验长度。
pub struct Reader<'a> {
    words: &'a [f64],
    pos: usize,
}
impl Reader<'_> {
    fn word(&mut self) -> f64 {
        let n = self.words[self.pos];
        self.pos += 1;
        n
    }
}
trait Decode: Sized {
    fn read(input: &mut Reader) -> Self;
}
macro_rules! scalar {
    ($t:ty) => {
        impl Decode for $t {
            fn read(input: &mut Reader) -> Self {
                input.word() as Self
            }
        }
    };
}
scalar!(usize);
scalar!(i32);
scalar!(u32);
scalar!(f64);
impl Decode for bool {
    fn read(input: &mut Reader) -> Self {
        input.word() != 0.
    }
}
impl<T: Decode> Decode for Option<T> {
    fn read(input: &mut Reader) -> Self {
        bool::read(input).then(|| T::read(input))
    }
}
impl<T: Decode> Decode for Vec<T> {
    fn read(input: &mut Reader) -> Self {
        let n = usize::read(input);
        assert!(n <= input.words.len());
        (0..n).map(|_| T::read(input)).collect()
    }
}
#[allow(non_snake_case, non_upper_case_globals, dead_code)]
pub mod program {
    include!("../compiled/program.rs");
}
pub fn read(words: &[f64]) -> program::Program {
    let mut r = Reader { words, pos: 0 };
    let p = program::Program::read(&mut r);
    assert_eq!(r.pos, words.len());
    p
}
