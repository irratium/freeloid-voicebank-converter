pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub struct Json {
    out: String,
    indent: usize,
}

#[allow(dead_code)]
impl Json {
    pub fn new() -> Self {
        Self {
            out: String::new(),
            indent: 0,
        }
    }
    pub fn begin_obj(&mut self) {
        self.out.push('{');
        self.indent += 2;
    }
    pub fn end_obj(&mut self) {
        self.indent -= 2;
        self.out.push('\n');
        self.pad();
        self.out.push('}');
    }
    pub fn pad(&mut self) {
        for _ in 0..self.indent {
            self.out.push(' ');
        }
    }
    pub fn raw(&mut self, s: &str) {
        self.out.push_str(s);
    }
    pub fn field(&mut self, key: &str, val: &str, comma: bool) {
        self.out.push('\n');
        self.pad();
        self.out.push_str(&esc(key));
        self.out.push_str(": ");
        self.out.push_str(val);
        if comma {
            self.out.push(',');
        }
    }
    pub fn field_str(&mut self, key: &str, val: &str, comma: bool) {
        self.field(key, &esc(val), comma);
    }
    pub fn field_u64(&mut self, key: &str, val: u64, comma: bool) {
        self.field(key, &val.to_string(), comma);
    }
    pub fn begin_field_obj(&mut self, key: &str) {
        self.out.push('\n');
        self.pad();
        self.out.push_str(&esc(key));
        self.out.push_str(": {");
        self.indent += 2;
    }
    pub fn begin_field_arr(&mut self, key: &str) {
        self.out.push('\n');
        self.pad();
        self.out.push_str(&esc(key));
        self.out.push_str(": [");
        self.indent += 2;
    }
    pub fn obj_field_end(&mut self, comma: bool) {
        self.indent -= 2;
        self.out.push('\n');
        self.pad();
        self.out.push('}');
        if comma {
            self.out.push(',');
        }
    }
    pub fn arr_field_end(&mut self, comma: bool) {
        self.indent -= 2;
        self.out.push('\n');
        self.pad();
        self.out.push(']');
        if comma {
            self.out.push(',');
        }
    }
    pub fn array_obj_open(&mut self) {
        self.out.push('\n');
        self.pad();
        self.out.push('{');
        self.indent += 2;
    }
    pub fn array_obj_close(&mut self, comma: bool) {
        self.indent -= 2;
        self.out.push('\n');
        self.pad();
        self.out.push('}');
        if comma {
            self.out.push(',');
        }
    }
    pub fn finish(self) -> String {
        self.out
    }
}
