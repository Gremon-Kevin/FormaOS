const fs = require('fs');
const p = 'D:/formasrc/src/core/arch/idt_traps.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// Replace the `if is_user {` that guards the swap-in / lazy-alloc block.
// We insert a cr2_in_user_vma probe right before it and relax the guard.
const needle = '    if is_user {' + NL +
'    // demand paging';

const repl =
'    // Kernel-mode fault (e.g. copy_from_user reading a swapped-out user page)' + NL +
'    // still has CR2 inside the current process user VMA -- treat it the same' + NL +
'    // as a user fault so swap-in / lazy-alloc can recover it instead of halting.' + NL +
'    let cr2_in_user_vma = {' + NL +
'        let pid0 = crate::sched::current_pid();' + NL +
'        let procs0 = crate::process::table_locked();' + NL +
'        procs0.iter().find(|p| p.pid == pid0)' + NL +
'            .map(|proc| crate::vmm::vma_find(&proc.vmas, cr2).is_some())' + NL +
'            .unwrap_or(false)' + NL +
'    };' + NL +
'    if is_user || cr2_in_user_vma {' + NL +
'    // demand paging';

if (s.includes(needle)) {
  s = s.replace(needle, repl);
  fs.writeFileSync(p, s, 'utf8');
  console.log('exc_pf patched');
} else {
  console.log('needle not found');
}
