// libvk::math —— 最小线性代数（Vulkan 语义的 MVP 传递用）。
// 列主序 4x4，与 GLSL/Vulkan 一致：clip = M * vec4(pos,1)。

#[derive(Clone, Copy)]
pub struct Mat4 {
    pub m: [[f32; 4]; 4],
}

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4 {
        m: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub fn translate(x: f32, y: f32, z: f32) -> Mat4 {
        let mut r = Mat4::IDENTITY;
        r.m[3] = [x, y, z, 1.0];
        r
    }

    /// 绕 Y 轴旋转（弧度）。
    pub fn rotate_y(rad: f32) -> Mat4 {
        let (s, c) = (sinf(rad), cosf(rad));
        let mut r = Mat4::IDENTITY;
        r.m[0][0] = c;
        r.m[0][2] = -s;
        r.m[2][0] = s;
        r.m[2][2] = c;
        r
    }

    pub fn rotate_x(rad: f32) -> Mat4 {
        let (s, c) = (sinf(rad), cosf(rad));
        let mut r = Mat4::IDENTITY;
        r.m[1][1] = c;
        r.m[1][2] = s;
        r.m[2][1] = -s;
        r.m[2][2] = c;
        r
    }

    /// Vulkan 惯例的透视矩阵：z ∈ [-near, 0] 映射到 [-1, 1]。
    pub fn perspective(fovy_rad: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let f = 1.0 / tanf(fovy_rad * 0.5);
        let mut r = Mat4 { m: [[0.0; 4]; 4] };
        r.m[0][0] = f / aspect;
        r.m[1][1] = f;
        r.m[2][2] = far / (near - far);
        r.m[2][3] = -1.0;
        r.m[3][2] = (near * far) / (near - far);
        r
    }

    pub fn mul(&self, o: &Mat4) -> Mat4 {
        let mut r = Mat4 { m: [[0.0; 4]; 4] };
        for col in 0..4 {
            for row in 0..4 {
                let mut s = 0.0;
                for k in 0..4 {
                    // 列主序：A[k][row] * B[col][k]
                    s += self.m[k][row] * o.m[col][k];
                }
                r.m[col][row] = s;
            }
        }
        r
    }

    pub fn transform(&self, p: [f32; 3]) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for j in 0..4 {
            out[j] = self.m[0][j] * p[0] + self.m[1][j] * p[1] + self.m[2][j] * p[2] + self.m[3][j];
        }
        out
    }
}

// 不依赖 libm/浮点 intrinsics：内核/用户态共用一套小实现。
pub fn sinf(x: f32) -> f32 {
    // 归一化到 [-π, π] 后用 7 阶泰勒。
    let pi = 3.141_592_7f32;
    let mut v = x;
    while v > pi {
        v -= 2.0 * pi;
    }
    while v < -pi {
        v += 2.0 * pi;
    }
    let v2 = v * v;
    v * (1.0 - v2 / 6.0 + v2 * v2 / 120.0 - v2 * v2 * v2 / 5040.0)
}

pub fn cosf(x: f32) -> f32 {
    sinf(x + 1.570_796_3)
}

pub fn tanf(x: f32) -> f32 {
    sinf(x) / cosf(x)
}

pub fn sqrtf(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut g = x;
    for _ in 0..16 {
        g = 0.5 * (g + x / g);
    }
    g
}
