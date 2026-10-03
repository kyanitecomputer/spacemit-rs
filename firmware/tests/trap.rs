use spacemit_firmware::trap::{n308_interrupt_code, rt24_interrupt_code};

#[test]
fn n308_timer_and_mailbox_dispatch_ignore_saved_interrupt_state() {
    // Source-backed N308 fields: MPIL23:16, MPIE27, MPP29:28, MINHV30.
    let states = [0, 0xff << 16, 1 << 27, 3 << 28, 1 << 30, 0x78ff_0000];
    for code in [7, 68] {
        for state in states {
            let saved_mcause = (1 << 31) | state | code;
            assert_eq!(n308_interrupt_code(saved_mcause), Some(code as usize));
            assert_eq!(saved_mcause, (1 << 31) | state | code);
        }
    }
    // Reviewer's deterministic failure with the former standard cause decoder.
    assert_eq!(n308_interrupt_code(0xb800_0007), Some(7));
}

#[test]
fn n308_exception_and_exccode_bounds() {
    assert_eq!(n308_interrupt_code(0x7800_0007), None);
    assert_eq!(n308_interrupt_code(7), None);
    assert_eq!(n308_interrupt_code(0xffff_ffff), Some(0xfff));
}

#[test]
fn rt24_only_removes_standard_interrupt_bit() {
    let interrupt = 1usize << (usize::BITS - 1);
    for code in [7, 11, 0x3800_0007] {
        assert_eq!(rt24_interrupt_code(interrupt | code), Some(code));
        assert_eq!(rt24_interrupt_code(code), None);
    }
    assert_eq!(rt24_interrupt_code(0), None);
}
