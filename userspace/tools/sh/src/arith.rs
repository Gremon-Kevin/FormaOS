// 算术展开 $((...)):递归下降整数求值。
// 支持 + - * / %、一元负号、括号、比较 == != < > <= >=、逻辑 && ||、
// 变量名(从环境/位置参数取十进制,缺失为 0)。
struct Parser<'a> {
    b: &'a [u8],
    p: usize,
}

pub(crate) fn eval(src: &[u8]) -> i32 {
    let mut px = Parser { b: src, p: 0 };
    px.skip_ws();
    let v = px.logic();
    v
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.p < self.b.len() && (self.b[self.p] == b' ' || self.b[self.p] == b'\t') {
            self.p += 1;
        }
    }

    fn logic(&mut self) -> i32 {
        let mut v = self.bitor();
        loop {
            self.skip_ws();
            if self.match2(b'&', b'&') {
                let r = self.bitor();
                v = if v != 0 && r != 0 { 1 } else { 0 };
            } else if self.match2(b'|', b'|') {
                let r = self.bitor();
                v = if v != 0 || r != 0 { 1 } else { 0 };
            } else {
                break;
            }
        }
        v
    }

    fn bitor(&mut self) -> i32 {
        let mut v = self.bitxor();
        loop {
            self.skip_ws();
            if self.p < self.b.len() && self.b[self.p] == b'|'
                && self.p + 1 < self.b.len() && self.b[self.p + 1] != b'|'
            {
                self.p += 1;
                v |= self.bitxor();
            } else {
                break;
            }
        }
        v
    }

    fn bitxor(&mut self) -> i32 {
        let mut v = self.bitand();
        loop {
            self.skip_ws();
            if self.p < self.b.len() && self.b[self.p] == b'^' {
                self.p += 1;
                v ^= self.bitand();
            } else {
                break;
            }
        }
        v
    }

    fn bitand(&mut self) -> i32 {
        let mut v = self.equality();
        loop {
            self.skip_ws();
            if self.p < self.b.len() && self.b[self.p] == b'&'
                && self.p + 1 < self.b.len() && self.b[self.p + 1] != b'&'
            {
                self.p += 1;
                v &= self.equality();
            } else {
                break;
            }
        }
        v
    }

    fn equality(&mut self) -> i32 {
        let mut v = self.relational();
        loop {
            self.skip_ws();
            if self.match2(b'=', b'=') {
                v = if v == self.relational() { 1 } else { 0 };
            } else if self.match2(b'!', b'=') {
                v = if v != self.relational() { 1 } else { 0 };
            } else {
                break;
            }
        }
        v
    }

    fn relational(&mut self) -> i32 {
        let mut v = self.additive();
        loop {
            self.skip_ws();
            if self.match2(b'<', b'=') {
                v = if v <= self.additive() { 1 } else { 0 };
            } else if self.match2(b'>', b'=') {
                v = if v >= self.additive() { 1 } else { 0 };
            } else if self.p < self.b.len() && self.b[self.p] == b'<' {
                self.p += 1;
                v = if v < self.additive() { 1 } else { 0 };
            } else if self.p < self.b.len() && self.b[self.p] == b'>' {
                self.p += 1;
                v = if v > self.additive() { 1 } else { 0 };
            } else {
                break;
            }
        }
        v
    }

    fn additive(&mut self) -> i32 {
        let mut v = self.mul();
        loop {
            self.skip_ws();
            if self.p < self.b.len() && self.b[self.p] == b'+' {
                self.p += 1;
                v = v.wrapping_add(self.mul());
            } else if self.p < self.b.len() && self.b[self.p] == b'-' {
                self.p += 1;
                v = v.wrapping_sub(self.mul());
            } else {
                break;
            }
        }
        v
    }

    fn mul(&mut self) -> i32 {
        let mut v = self.unary();
        loop {
            self.skip_ws();
            if self.p < self.b.len() && matches!(self.b[self.p], b'*' | b'/' | b'%') {
                let op = self.b[self.p];
                self.p += 1;
                let r = self.unary();
                v = match op {
                    b'*' => v.wrapping_mul(r),
                    b'/' => if r == 0 { 0 } else { v.wrapping_div(r) },
                    _ => if r == 0 { 0 } else { v.wrapping_rem(r) },
                };
            } else {
                break;
            }
        }
        v
    }

    fn unary(&mut self) -> i32 {
        self.skip_ws();
        if self.p < self.b.len() && self.b[self.p] == b'-' {
            self.p += 1;
            return self.unary().wrapping_neg();
        }
        if self.p < self.b.len() && self.b[self.p] == b'+' {
            self.p += 1;
            return self.unary();
        }
        if self.p < self.b.len() && self.b[self.p] == b'!' {
            self.p += 1;
            return if self.unary() == 0 { 1 } else { 0 };
        }
        self.primary()
    }

    fn primary(&mut self) -> i32 {
        self.skip_ws();
        if self.p >= self.b.len() {
            return 0;
        }
        if self.b[self.p] == b'(' {
            self.p += 1;
            let v = self.logic();
            self.skip_ws();
            if self.p < self.b.len() && self.b[self.p] == b')' {
                self.p += 1;
            }
            return v;
        }
        // 数字
        if self.b[self.p].is_ascii_digit() {
            let start = self.p;
            while self.p < self.b.len() && self.b[self.p].is_ascii_digit() {
                self.p += 1;
            }
            let mut v = 0i32;
            for &c in &self.b[start..self.p] {
                v = v.wrapping_mul(10).wrapping_add((c - b'0') as i32);
            }
            return v;
        }
        // 变量名:取环境值
        let start = self.p;
        while self.p < self.b.len()
            && (self.b[self.p].is_ascii_alphanumeric() || self.b[self.p] == b'_')
        {
            self.p += 1;
        }
        if self.p == start {
            self.p += 1;
            return 0;
        }
        let name = &self.b[start..self.p];
        let mut key = [0u8; 64];
        let kn = name.len().min(63);
        key[..kn].copy_from_slice(&name[..kn]);
        key[kn] = 0;
        let mut val = [0u8; 256];
        let vn = unsafe {
            libsystem::api::getenv_raw(
                key.as_ptr() as *const libc::c_char,
                val.as_mut_ptr() as *mut libc::c_char,
                val.len(),
            )
        };
        if vn > 0 {
            crate::utils::dec_to_u32(&val[..vn as usize]).unwrap_or(0) as i32
        } else {
            0
        }
    }

    fn match2(&mut self, a: u8, b: u8) -> bool {
        if self.p + 1 < self.b.len() && self.b[self.p] == a && self.b[self.p + 1] == b {
            self.p += 2;
            true
        } else {
            false
        }
    }
}
