//! Byte-exact encoder tests for both targets. The expected bytes were
//! produced by the system assembler (clang/LLVM 17) from the instruction text
//! in each comment, so the AArch64 encoder is checked on any host.

use embercall::jit::{a64, x64};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn x64_one(f: impl FnOnce(&mut x64::Asm)) -> String {
    let mut a = x64::Asm::new();
    f(&mut a);
    hex(&a.finish().unwrap().bytes)
}

fn a64_one(f: impl FnOnce(&mut a64::Asm)) -> u32 {
    let mut a = a64::Asm::new();
    f(&mut a);
    let b = a.finish().unwrap().bytes;
    assert_eq!(b.len(), 4, "expected one instruction");
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

#[test]
fn x64_register_moves_and_immediates() {
    use x64::*;
    assert_eq!(x64_one(|a| a.mov_rr(RAX, RCX)), "48 89 c8"); // mov rax, rcx
    assert_eq!(x64_one(|a| a.mov_rr(13, RSI)), "49 89 f5"); // mov r13, rsi
    assert_eq!(x64_one(|a| a.mov_rr(RBX, 12)), "4c 89 e3"); // mov rbx, r12
    assert_eq!(x64_one(|a| a.mov_imm(RAX, 5)), "48 c7 c0 05 00 00 00"); // mov rax, 5
    assert_eq!(x64_one(|a| a.mov_imm(RDX, -1)), "48 c7 c2 ff ff ff ff"); // mov rdx, -1
    assert_eq!(
        x64_one(|a| a.mov_imm(10, 0x12_3456_789a)),
        "49 ba 9a 78 56 34 12 00 00 00"
    ); // movabs r10
}

#[test]
fn x64_memory_operands_cover_rex_b_sib_and_rbp_r13_quirks() {
    use x64::*;
    assert_eq!(x64_one(|a| a.load(RAX, 13, 8)), "49 8b 45 08"); // mov rax, [r13+8]
    assert_eq!(x64_one(|a| a.load(9, 13, 0)), "4d 8b 4d 00"); // mov r9, [r13]
    assert_eq!(x64_one(|a| a.load(RSI, RBP, -56)), "48 8b 75 c8"); // mov rsi, [rbp-56]
    assert_eq!(x64_one(|a| a.store(13, 2000, 15)), "4d 89 bd d0 07 00 00"); // mov [r13+2000], r15
    assert_eq!(x64_one(|a| a.store(14, 8, RAX)), "49 89 46 08"); // mov [r14+8], rax
    assert_eq!(x64_one(|a| a.store(12, 16, RBX)), "49 89 5c 24 10"); // mov [r12+16], rbx
    assert_eq!(x64_one(|a| a.load(RCX, RSP, 8)), "48 8b 4c 24 08"); // mov rcx, [rsp+8]
    assert_eq!(x64_one(|a| a.lea(RSP, RBP, -40)), "48 8d 65 d8"); // lea rsp, [rbp-40]
}

#[test]
fn x64_alu_shift_and_multiply() {
    use x64::*;
    assert_eq!(x64_one(|a| a.alu_rr(Alu::Add, RDX, RCX)), "48 01 ca"); // add rdx, rcx
    assert_eq!(x64_one(|a| a.alu_rr(Alu::Sub, RDX, 8)), "4c 29 c2"); // sub rdx, r8
    assert_eq!(x64_one(|a| a.alu_rr(Alu::Cmp, 10, 11)), "4d 39 da"); // cmp r10, r11
    assert_eq!(x64_one(|a| a.alu_ri(Alu::Or, RDX, 4)), "48 83 ca 04"); // or rdx, 4
    assert_eq!(x64_one(|a| a.alu_ri(Alu::And, RDX, 3)), "48 83 e2 03"); // and rdx, 3
    assert_eq!(x64_one(|a| a.alu_ri(Alu::Cmp, RDX, 1)), "48 83 fa 01"); // cmp rdx, 1
    assert_eq!(x64_one(|a| a.alu_ri(Alu::Sub, RSP, 1000)), "48 81 ec e8 03 00 00"); // sub rsp, 1000
    assert_eq!(x64_one(|a| a.alu_ri(Alu::Add, RAX, 6)), "48 83 c0 06"); // add rax, 6
    assert_eq!(x64_one(|a| a.imul_rr(RDX, 11)), "49 0f af d3"); // imul rdx, r11
    assert_eq!(x64_one(|a| a.shift_ri(true, 11, 2)), "49 c1 fb 02"); // sar r11, 2
    assert_eq!(x64_one(|a| a.shift_ri(false, RAX, 3)), "48 c1 e0 03"); // shl rax, 3
    assert_eq!(x64_one(|a| a.setcc_rax(Cond::E)), "0f 94 c0 0f b6 c0"); // sete al; movzx eax, al
}

#[test]
fn x64_control_flow() {
    use x64::*;
    assert_eq!(x64_one(|a| a.call_r(RAX)), "ff d0");
    assert_eq!(x64_one(|a| a.call_r(11)), "41 ff d3");
    assert_eq!(x64_one(|a| a.push(RBP)), "55");
    assert_eq!(x64_one(|a| a.push(15)), "41 57");
    assert_eq!(x64_one(|a| a.pop(12)), "41 5c");
    assert_eq!(x64_one(|a| a.pop(RBX)), "5b");
    assert_eq!(x64_one(|a| a.ret()), "c3");
    // Forward jcc over a 3-byte instruction, then a backward jmp to the start.
    let s = x64_one(|a| {
        let top = a.new_label();
        let fwd = a.new_label();
        a.bind(top);
        a.jcc(Cond::Ne, fwd);
        a.mov_rr(RAX, RCX);
        a.bind(fwd);
        a.jmp(top);
    });
    assert_eq!(s, "0f 85 03 00 00 00 48 89 c8 e9 f2 ff ff ff");
}

#[test]
fn a64_data_processing() {
    use a64::*;
    assert_eq!(a64_one(|a| a.movz(3, 0x1234, 1)), 0xd2a24683); // mov x3, #0x12340000
    assert_eq!(a64_one(|a| a.movk(3, 0xbeef, 3)), 0xf2f7dde3); // movk x3, #0xbeef, lsl #48
    assert_eq!(a64_one(|a| a.mov(0, 1)), 0xaa0103e0); // mov x0, x1
    assert_eq!(a64_one(|a| a.add(0, 1, 2)), 0x8b020020); // add x0, x1, x2
    assert_eq!(a64_one(|a| a.adds(11, 11, 21)), 0xab15016b); // adds x11, x11, x21
    assert_eq!(a64_one(|a| a.subs(11, 13, 14)), 0xeb0e01ab); // subs x11, x13, x14
    assert_eq!(a64_one(|a| a.cmp(0, 1)), 0xeb01001f); // cmp x0, x1
    assert_eq!(a64_one(|a| a.cmp_shift(11, 17, Shift::Asr, 63)), 0xeb91fd7f); // cmp x11, x17, asr #63
    assert_eq!(a64_one(|a| a.add_imm(29, SP, 0)), 0x910003fd); // mov x29, sp
    assert_eq!(a64_one(|a| a.add_imm(SP, 29, 0)), 0x910003bf); // mov sp, x29
    assert_eq!(a64_one(|a| a.sub_imm(11, 9, 1)), 0xd100052b); // sub x11, x9, #1
    assert_eq!(a64_one(|a| a.sub_imm(SP, SP, 32)), 0xd10083ff); // sub sp, sp, #32
    assert_eq!(a64_one(|a| a.cmp_imm(2, 17)), 0xf100445f); // cmp x2, #17
    assert_eq!(a64_one(|a| a.mul(17, 11, 12)), 0x9b0c7d71); // mul x17, x11, x12
    assert_eq!(a64_one(|a| a.smulh(11, 11, 12)), 0x9b4c7d6b); // smulh x11, x11, x12
    assert_eq!(a64_one(|a| a.asr_imm(12, 10, 2)), 0x9342fd4c); // asr x12, x10, #2
    assert_eq!(a64_one(|a| a.lsl_imm(11, 11, 3)), 0xd37df16b); // lsl x11, x11, #3
    assert_eq!(a64_one(|a| a.and_imm(11, 9, 2, 0)), 0x9240052b); // and x11, x9, #3
    assert_eq!(a64_one(|a| a.orr_imm(11, 22, 1, 62)), 0xb27e02cb); // orr x11, x22, #4
    assert_eq!(a64_one(|a| a.cset(11, Cond::Lt)), 0x9a9fa7eb); // cset x11, lt
    assert_eq!(a64_one(|a| a.cset(0, Cond::Eq)), 0x9a9f17e0); // cset x0, eq
}

#[test]
fn a64_loads_stores_and_pairs() {
    use a64::*;
    assert_eq!(a64_one(|a| a.ldr(13, 20, 16)), 0xf9400a8d); // ldr x13, [x20, #16]
    assert_eq!(a64_one(|a| a.str(9, SP, 24)), 0xf9000fe9); // str x9, [sp, #24]
    assert_eq!(a64_one(|a| a.str(11, 19, 8)), 0xf900066b); // str x11, [x19, #8]
    assert_eq!(a64_one(|a| a.stp_pre(29, 30, -96)), 0xa9ba7bfd); // stp x29, x30, [sp, #-96]!
    assert_eq!(a64_one(|a| a.stp(19, 20, 16)), 0xa90153f3); // stp x19, x20, [sp, #16]
    assert_eq!(a64_one(|a| a.ldp(27, 28, 80)), 0xa94573fb); // ldp x27, x28, [sp, #80]
    assert_eq!(a64_one(|a| a.ldp_post(29, 30, 96)), 0xa8c67bfd); // ldp x29, x30, [sp], #96
    assert_eq!(a64_one(|a| a.blr(16)), 0xd63f0200); // blr x16
    assert_eq!(a64_one(|a| a.ret()), 0xd65f03c0); // ret
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

#[test]
fn a64_branch_offsets_are_scaled_words() {
    use a64::*;
    let mut a = Asm::new();
    let top = a.new_label();
    let fwd = a.new_label();
    a.bind(top);
    a.b_cond(Cond::Ne, fwd); // 0x0: b.ne 0xc
    a.mov(0, 1); // 0x4
    a.b(top); // 0x8: b 0x0
    a.bind(fwd);
    a.b(fwd); // 0xc: b 0xc
    let w = words(&a.finish().unwrap().bytes);
    assert_eq!(w, vec![0x54000061, 0xaa0103e0, 0x17fffffe, 0x14000000]);
}

#[test]
fn a64_long_conditional_branch_and_range_check() {
    use a64::*;
    let mut a = Asm::new();
    let l = a.new_label();
    a.b_cond_long(Cond::Lt, l); // b.ge +8; b l
    a.bind(l);
    assert_eq!(words(&a.finish().unwrap().bytes), vec![0x5400004a, 0x14000001]);

    // A short conditional branch past 1 MiB must be rejected, not truncated.
    let mut a = Asm::new();
    let far = a.new_label();
    a.b_cond(Cond::Eq, far);
    for _ in 0..(1 << 18) {
        a.mov(0, 0);
    }
    a.bind(far);
    assert!(a.finish().is_err());
}

#[test]
fn listings_name_every_instruction() {
    let mut a = a64::Asm::new();
    a.mov_imm(2, 0x1_0000_0005);
    a.cmp_shift(11, 17, a64::Shift::Asr, 63);
    let c = a.finish().unwrap();
    let text: Vec<&str> = c.listing.iter().map(|l| l.2.as_str()).collect();
    assert_eq!(
        text,
        vec![
            "movz x2, #0x5, lsl #0",
            "movk x2, #0x1, lsl #32",
            "cmp x11, x17, asr #63"
        ]
    );
    let mut x = x64::Asm::new();
    x.load(x64::RAX, 13, 8);
    assert_eq!(x.finish().unwrap().listing[0].2, "mov rax, qword [r13+8]");
}
