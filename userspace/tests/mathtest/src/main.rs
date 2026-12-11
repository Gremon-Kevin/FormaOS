// mathtest — FormaOS C 运行时 P4 回归：libm（FreeBSD msun double/float + fenv）。
//
// 期望值用闭式常数或恒等式，容差按 double/float 的 ulp 量级设定；取整函数
// 额外验证 fegetround/fesetround 真的改变 x87 的舍入行为（forma_rint.c 走
// frndint）。失败打印 FAIL 行并以非零码退出。
#![feature(restricted_std)]

use std::f64::consts::{E, PI};
use std::os::raw::{c_int, c_long, c_longlong, c_void};

extern "C" {
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;

    fn sin(x: f64) -> f64;
    fn cos(x: f64) -> f64;
    fn tan(x: f64) -> f64;
    fn asin(x: f64) -> f64;
    fn acos(x: f64) -> f64;
    fn atan(x: f64) -> f64;
    fn atan2(y: f64, x: f64) -> f64;
    fn sinh(x: f64) -> f64;
    fn cosh(x: f64) -> f64;
    fn tanh(x: f64) -> f64;
    fn asinh(x: f64) -> f64;
    fn acosh(x: f64) -> f64;
    fn atanh(x: f64) -> f64;
    fn exp(x: f64) -> f64;
    fn exp2(x: f64) -> f64;
    fn expm1(x: f64) -> f64;
    fn log(x: f64) -> f64;
    fn log10(x: f64) -> f64;
    fn log2(x: f64) -> f64;
    fn log1p(x: f64) -> f64;
    fn pow(x: f64, y: f64) -> f64;
    fn sqrt(x: f64) -> f64;
    fn cbrt(x: f64) -> f64;
    fn hypot(x: f64, y: f64) -> f64;
    fn erf(x: f64) -> f64;
    fn erfc(x: f64) -> f64;
    fn tgamma(x: f64) -> f64;
    fn lgamma(x: f64) -> f64;
    fn lgamma_r(x: f64, sign: *mut c_int) -> f64;
    fn fabs(x: f64) -> f64;
    fn fmod(x: f64, y: f64) -> f64;
    fn remainder(x: f64, y: f64) -> f64;
    fn remquo(x: f64, y: f64, quo: *mut c_int) -> f64;
    fn copysign(x: f64, y: f64) -> f64;
    fn fdim(x: f64, y: f64) -> f64;
    fn fmax(x: f64, y: f64) -> f64;
    fn fmin(x: f64, y: f64) -> f64;
    fn fma(x: f64, y: f64, z: f64) -> f64;
    fn nextafter(x: f64, y: f64) -> f64;
    fn scalbn(x: f64, n: c_int) -> f64;
    fn scalbln(x: f64, n: c_long) -> f64;
    fn ldexp(x: f64, n: c_int) -> f64;
    fn frexp(x: f64, e: *mut c_int) -> f64;
    fn modf(x: f64, iptr: *mut f64) -> f64;
    fn ilogb(x: f64) -> c_int;
    fn logb(x: f64) -> f64;
    fn significand(x: f64) -> f64;
    fn sinpi(x: f64) -> f64;
    fn cospi(x: f64) -> f64;
    fn finite(x: f64) -> c_int;

    fn rint(x: f64) -> f64;
    fn nearbyint(x: f64) -> f64;
    fn lrint(x: f64) -> c_long;
    fn llrint(x: f64) -> c_longlong;
    fn lround(x: f64) -> c_long;
    fn llround(x: f64) -> c_longlong;

    fn sqrtf(x: f32) -> f32;
    fn powf(x: f32, y: f32) -> f32;
    fn expf(x: f32) -> f32;
    fn logf(x: f32) -> f32;
    fn expm1f(x: f32) -> f32;
    fn log1pf(x: f32) -> f32;
    fn fabsf(x: f32) -> f32;
    fn fmodf(x: f32, y: f32) -> f32;
    fn ceilf(x: f32) -> f32;
    fn floorf(x: f32) -> f32;
    fn roundf(x: f32) -> f32;
    fn truncf(x: f32) -> f32;
    fn fmaxf(x: f32, y: f32) -> f32;
    fn fminf(x: f32, y: f32) -> f32;
    fn tgammaf(x: f32) -> f32;
    fn isnanf(x: f32) -> c_int;

    fn fegetround() -> c_int;
    fn fesetround(mode: c_int) -> c_int;
    fn feclearexcept(excepts: c_int) -> c_int;
    fn feraiseexcept(excepts: c_int) -> c_int;
    fn fetestexcept(excepts: c_int) -> c_int;
}

const FE_TONEAREST: c_int = 0;
const FE_DOWNWARD: c_int = 1;
const FE_UPWARD: c_int = 2;
const FE_TOWARDZERO: c_int = 3;
const FE_INVALID: c_int = 0x01;
const FE_DIVBYZERO: c_int = 0x04;
const FE_INEXACT: c_int = 0x20;

static mut FAILURES: u32 = 0;

fn c_write(fd: c_int, data: &[u8]) {
    unsafe {
        let _ = write(fd, data.as_ptr() as *const c_void, data.len());
    }
}

fn fail(what: &str, expected: &str, got: &str) {
    unsafe { FAILURES += 1 };
    let msg = format!("FAIL {}: expected {} got {}\n", what, expected, got);
    c_write(2, msg.as_bytes());
}

fn check_close(what: &str, expected: f64, got: f64, tol: f64) {
    if (got - expected).abs() > tol {
        fail(what, &format!("{:.17e}", expected), &format!("{:.17e}", got));
    }
}

fn check_i64(what: &str, expected: i64, got: i64) {
    if expected != got {
        fail(what, &expected.to_string(), &got.to_string());
    }
}

fn check_bool(what: &str, ok: bool) {
    if !ok {
        fail(what, "true", "false");
    }
}

fn trig() {
    unsafe {
        check_close("sin(pi/6)", 0.5, sin(PI / 6.0), 1e-15);
        check_close("cos(pi/3)", 0.5, cos(PI / 3.0), 1e-15);
        check_close("tan(pi/4)", 1.0, tan(PI / 4.0), 1e-15);
        check_close("asin(0.5)", PI / 6.0, asin(0.5), 1e-15);
        check_close("acos(0.5)", PI / 3.0, acos(0.5), 1e-15);
        check_close("atan(1)", PI / 4.0, atan(1.0), 1e-15);
        check_close("atan2(1,1)", PI / 4.0, atan2(1.0, 1.0), 1e-15);
        check_close("atan2(1,-1)", 3.0 * PI / 4.0, atan2(1.0, -1.0), 1e-15);
        check_close("atan2(-0,-1)", -PI, atan2(-0.0, -1.0), 1e-15);

        // 大参数归约：把 2^20 个周期的偏移加进去仍应准确
        let x = 1024.0 * 2.0 * PI + PI / 6.0;
        check_close("sin(1024 periods + pi/6)", 0.5, sin(x), 1e-13);

        check_close("sinh(1)", (E - 1.0 / E) / 2.0, sinh(1.0), 1e-15);
        check_close("cosh(1)", (E + 1.0 / E) / 2.0, cosh(1.0), 1e-15);
        check_close("tanh(1)", (E * E - 1.0) / (E * E + 1.0), tanh(1.0), 1e-15);
        check_close("asinh(sinh(2))", 2.0, asinh(sinh(2.0)), 1e-14);
        check_close("acosh(cosh(2))", 2.0, acosh(cosh(2.0)), 1e-14);
        check_close("atanh(tanh(0.5))", 0.5, atanh(tanh(0.5)), 1e-15);

        check_close("sinpi(0.5)", 1.0, sinpi(0.5), 1e-15);
        check_close("cospi(0.5)", 0.0, cospi(0.5), 1e-16);
        check_close("sinpi(1)", 0.0, sinpi(1.0), 1e-16);
    }
}

fn exponential() {
    unsafe {
        check_close("exp(1)", E, exp(1.0), 1e-15);
        check_close("exp(0)", 1.0, exp(0.0), 0.0);
        check_close("exp2(10)", 1024.0, exp2(10.0), 0.0);
        check_close("expm1(1e-12)", 1e-12 + 0.5e-24, expm1(1e-12), 1e-27);
        check_close("log(e)", 1.0, log(E), 1e-16);
        check_close("log10(1000)", 3.0, log10(1000.0), 1e-16);
        check_close("log2(1024)", 10.0, log2(1024.0), 1e-15);
        check_close("log1p(1e-12)", 1e-12 - 0.5e-24, log1p(1e-12), 1e-27);
        check_close("pow(2,10)", 1024.0, pow(2.0, 10.0), 0.0);
        check_close("pow(2,-10)", 1.0 / 1024.0, pow(2.0, -10.0), 0.0);
        check_close("sqrt(2)", 2.0f64.sqrt(), sqrt(2.0), 0.0);
        check_close("cbrt(27)", 3.0, cbrt(27.0), 0.0);
        check_close("cbrt(-27)", -3.0, cbrt(-27.0), 0.0);
        check_close("hypot(3,4)", 5.0, hypot(3.0, 4.0), 0.0);
        check_close("hypot(1e300,1e300)", 1e300 * 2.0f64.sqrt(), hypot(1e300, 1e300), 1e285);
    }
}

fn special() {
    unsafe {
        check_close("erf(0)", 0.0, erf(0.0), 1e-16);
        check_close("erf(1)", 0.84270079294971486934, erf(1.0), 1e-15);
        check_close("erfc(1)", 0.15729920705028513066, erfc(1.0), 1e-15);
        check_close("tgamma(5)", 24.0, tgamma(5.0), 1e-13);
        check_close("tgamma(0.5)", PI.sqrt(), tgamma(0.5), 1e-14);
        check_close("tgamma(-0.5)", -2.0 * PI.sqrt(), tgamma(-0.5), 1e-13);
        check_close("lgamma(5)", 24.0f64.ln(), lgamma(5.0), 1e-15);

        let mut sign: c_int = 0;
        check_close("lgamma_r(5)", 24.0f64.ln(), lgamma_r(5.0, &mut sign), 1e-15);
        check_i64("lgamma_r(5) sign", 1, sign as i64);
        check_close("lgamma_r(-0.5)", (2.0 * PI.sqrt()).ln(), lgamma_r(-0.5, &mut sign), 1e-15);
        check_i64("lgamma_r(-0.5) sign", -1, sign as i64);

        check_close("fmod(10,3)", 1.0, fmod(10.0, 3.0), 0.0);
        check_close("fmod(-10,3)", -1.0, fmod(-10.0, 3.0), 0.0);
        check_close("remainder(10,3)", 1.0, remainder(10.0, 3.0), 0.0);
        check_close("remainder(11,3)", -1.0, remainder(11.0, 3.0), 0.0);
        let mut quo: c_int = 0;
        check_close("remquo(11,3)", -1.0, remquo(11.0, 3.0, &mut quo), 0.0);
        check_i64("remquo(11,3) quo", 4, quo as i64);

        check_close("fabs(-2.5)", 2.5, fabs(-2.5), 0.0);
        check_close("copysign(3,-0)", -3.0, copysign(3.0, -0.0), 0.0);
        check_close("fdim(5,3)", 2.0, fdim(5.0, 3.0), 0.0);
        check_close("fdim(3,5)", 0.0, fdim(3.0, 5.0), 0.0);
        check_close("fmax(3,2)", 3.0, fmax(3.0, 2.0), 0.0);
        check_close("fmax(NaN,2)", 2.0, fmax(f64::NAN, 2.0), 0.0);
        check_close("fmin(NaN,2)", 2.0, fmin(f64::NAN, 2.0), 0.0);
        check_close("fmin(-0,+0)", -0.0, fmin(-0.0, 0.0), 0.0);

        // fma 的关键性质：a*b 的误差由 z 抵消
        let a = 2.0f64.powi(27) + 1.0;
        let b = 2.0f64.powi(27) - 1.0;
        check_close("fma exact cancellation", -1.0, fma(a, b, -2.0f64.powi(54)), 0.0);

        check_close("nextafter(1,2) is 1+eps", 1.0 + f64::EPSILON, nextafter(1.0, 2.0), 0.0);
        check_close("nextafter(1,1)", 1.0, nextafter(1.0, 1.0), 0.0);
        check_close("nextafter(0,1)", f64::from_bits(1), nextafter(0.0, 1.0), 0.0);

        check_i64("ilogb(8)", 3, ilogb(8.0) as i64);
        check_close("logb(8)", 3.0, logb(8.0), 0.0);
        check_close("scalbn(1.5,4)", 24.0, scalbn(1.5, 4), 0.0);
        check_close("scalbln(1.5,4)", 24.0, scalbln(1.5, 4), 0.0);
        check_close("ldexp(3,4)", 48.0, ldexp(3.0, 4), 0.0);

        let mut e: c_int = 0;
        check_close("frexp(8) mantissa", 0.5, frexp(8.0, &mut e), 0.0);
        check_i64("frexp(8) exponent", 4, e as i64);
        let mut ip: f64 = 0.0;
        check_close("modf(3.75) frac", 0.75, modf(3.75, &mut ip), 0.0);
        check_close("modf(3.75) int", 3.0, ip, 0.0);

        check_close("significand(8)", 1.0, significand(8.0), 0.0);
        check_i64("finite(1)", 1, finite(1.0) as i64);
        check_i64("finite(inf)", 0, finite(f64::INFINITY) as i64);
    }
}

fn rounding() {
    unsafe {
        check_i64("initial rounding is nearest", FE_TONEAREST as i64, fegetround() as i64);
        check_i64("fesetround(up)", 0, fesetround(FE_UPWARD) as i64);
        check_i64("fegetround(up)", FE_UPWARD as i64, fegetround() as i64);
        check_close("rint(1.2) upward", 2.0, rint(1.2), 0.0);
        check_close("rint(-1.2) upward", -1.0, rint(-1.2), 0.0);

        check_i64("fesetround(down)", 0, fesetround(FE_DOWNWARD) as i64);
        check_close("rint(1.8) downward", 1.0, rint(1.8), 0.0);
        check_close("rint(-1.8) downward", -2.0, rint(-1.8), 0.0);

        check_i64("fesetround(towardzero)", 0, fesetround(FE_TOWARDZERO) as i64);
        check_close("rint(1.8) towardzero", 1.0, rint(1.8), 0.0);
        check_close("rint(-1.8) towardzero", -1.0, rint(-1.8), 0.0);

        check_i64("fesetround(nearest)", 0, fesetround(FE_TONEAREST) as i64);
        check_close("rint(2.5) nearest", 2.0, rint(2.5), 0.0);
        check_close("rint(3.5) nearest", 4.0, rint(3.5), 0.0);
        check_close("nearbyint(2.5)", 2.0, nearbyint(2.5), 0.0);

        check_i64("lrint(2.5)", 2, lrint(2.5) as i64);
        check_i64("lrint(3.5)", 4, lrint(3.5) as i64);
        check_i64("llrint(-2.5)", -2, llrint(-2.5) as i64);
        check_i64("lround(2.5)", 3, lround(2.5) as i64);
        check_i64("lround(-2.5)", -3, lround(-2.5) as i64);
        check_i64("llround(2.5)", 3, llround(2.5) as i64);
        // lround 溢出属未指定值（C11 7.12.9.7），只要求不崩溃；不锁值。
        let _ = lround(1e300);

        // fenv 异常标志是软件记录的 sticky 位
        feclearexcept(FE_INVALID | FE_DIVBYZERO);
        check_i64("exc cleared", 0, fetestexcept(FE_INVALID | FE_DIVBYZERO) as i64);
        feraiseexcept(FE_DIVBYZERO);
        check_i64("exc divbyzero set", FE_DIVBYZERO as i64, fetestexcept(FE_INVALID | FE_DIVBYZERO) as i64);
        feclearexcept(FE_DIVBYZERO);
        check_i64("exc divbyzero cleared", 0, fetestexcept(FE_INVALID | FE_DIVBYZERO) as i64);
        let _ = FE_INEXACT;
    }
}

fn float_bits() {
    unsafe {
        check_bool("sqrtf(2)", (sqrtf(2.0) - 2.0f32.sqrt()).abs() == 0.0);
        check_bool("powf(2,10)", powf(2.0, 10.0) == 1024.0);
        check_bool("expf(0)", expf(0.0) == 1.0);
        check_bool("logf(e)", (logf(std::f32::consts::E) - 1.0).abs() < 1e-6);
        check_bool("expm1f(1e-6)", (expm1f(1e-6) - 1e-6).abs() < 1e-12);
        check_bool("log1pf(1e-6)", (log1pf(1e-6) - 1e-6).abs() < 1e-12);
        check_bool("fabsf(-1.5)", fabsf(-1.5) == 1.5);
        check_bool("fmodf(10,3)", fmodf(10.0, 3.0) == 1.0);
        check_bool("ceilf(-1.2)", ceilf(-1.2) == -1.0);
        check_bool("floorf(-1.2)", floorf(-1.2) == -2.0);
        check_bool("roundf(-1.5)", roundf(-1.5) == -2.0);
        check_bool("truncf(-1.9)", truncf(-1.9) == -1.0);
        check_bool("fmaxf(NaN,2)", fmaxf(f32::NAN, 2.0) == 2.0);
        check_bool("fminf(NaN,2)", fminf(f32::NAN, 2.0) == 2.0);
        check_bool("tgammaf(5)", (tgammaf(5.0) - 24.0).abs() < 1e-3);
        check_i64("isnanf(NaN)", 1, isnanf(f32::NAN) as i64);
        check_i64("isnanf(1)", 0, isnanf(1.0) as i64);
    }
}

fn main() {
    trig();
    exponential();
    special();
    rounding();
    float_bits();

    unsafe {
        if FAILURES == 0 {
            println!("mathtest: all ok");
            std::process::exit(0);
        } else {
            let msg = format!("mathtest: FAILED ({})\n", FAILURES);
            c_write(2, msg.as_bytes());
            std::process::exit(1);
        }
    }
}
