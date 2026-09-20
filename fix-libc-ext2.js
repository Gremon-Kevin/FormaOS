const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/forma/posix_std_ext.rs';
let t = fs.readFileSync(p, 'utf8');
// rename macro calls to local impl_cc
t = t.split('impl_copy_clone!(').join('impl_cc!(');
// remove local sockaddr + sa_family_t block
t = t.replace(
  /#\[repr\(C\)\]\npub struct sockaddr \{\n    pub sa_family: sa_family_t,\n    pub sa_data: \[c_char; 14\],\n\}\nimpl_cc!\(sockaddr\);\n\npub type sa_family_t = u16;\n\n/,
  ''
);
fs.writeFileSync(p, t, 'utf8');
const uses = (t.match(/impl_cc!\(/g) || []).length;
console.log(`impl_cc uses=${uses}, sockaddr=${t.includes('pub struct sockaddr {')}, macro def=${t.includes('macro_rules! impl_cc')}`);
