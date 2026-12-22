//! Float functions. They come from the same `libm` the interpreter uses, so
//! both backends give the same bits on every machine.

macro_rules! unary {
    ($($name:ident => $f:path),* $(,)?) => {$(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(x: u64) -> u64 {
            $f(f64::from_bits(x)).to_bits()
        }
    )*};
}

unary! {
    tarn_float_abs => libm::fabs,
    tarn_float_floor => libm::floor,
    tarn_float_ceil => libm::ceil,
    tarn_float_round => libm::round,
    tarn_float_trunc => libm::trunc,
    tarn_float_sqrt => libm::sqrt,
    tarn_float_exp => libm::exp,
    tarn_float_ln => libm::log,
    tarn_float_sin => libm::sin,
    tarn_float_cos => libm::cos,
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_float_pow(x: u64, y: u64) -> u64 {
    libm::pow(f64::from_bits(x), f64::from_bits(y)).to_bits()
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_float_rem(x: u64, y: u64) -> u64 {
    libm::fmod(f64::from_bits(x), f64::from_bits(y)).to_bits()
}
