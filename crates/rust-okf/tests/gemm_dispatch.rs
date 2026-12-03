//! Exercise real, complex and half GEMM dispatch, including on x86 machines
//! where FMA is available but the full V3 feature set is not.

fn product<T: Copy + 'static>(zero: T, one: T, left: T, right: T) -> Vec<T> {
    let lhs = [left; 64];
    let rhs = [right; 64];
    let mut output = vec![zero; 64];
    // Column-major 8x8 matrices have 64 initialized elements and are disjoint.
    unsafe {
        gemm::gemm(
            8,
            8,
            8,
            output.as_mut_ptr(),
            8,
            1,
            false,
            lhs.as_ptr(),
            8,
            1,
            rhs.as_ptr(),
            8,
            1,
            zero,
            one,
            false,
            false,
            false,
            gemm::Parallelism::None,
        );
    }
    output
}

#[test]
fn real_complex_and_half_dispatch_produce_the_expected_product() {
    assert!(product(0.0_f32, 1.0, 1.0, 1.0)
        .iter()
        .all(|x| (*x - 8.0).abs() < 1e-5));
    let zero = gemm::c32::new(0.0, 0.0);
    let one = gemm::c32::new(1.0, 0.0);
    assert!(product(
        zero,
        one,
        gemm::c32::new(1.0, 1.0),
        gemm::c32::new(1.0, -1.0)
    )
    .iter()
    .all(|x| (x.re - 16.0).abs() < 1e-5 && x.im.abs() < 1e-5));
    let zero = gemm::f16::from_f32(0.0);
    let one = gemm::f16::from_f32(1.0);
    assert!(product(zero, one, one, one)
        .iter()
        .all(|x| (x.to_f32() - 8.0).abs() < 1e-3));
}
