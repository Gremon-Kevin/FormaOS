/* forma_termcap.c：内置 termcap（xterm-256color 能力表）。
 *
 * 为什么自带：镜像只有 terminfo 数据、没有 ncurses/libtinfo；而 zsh 的 ZLE
 * 通过 termcap 接口（tgetent/tgetstr/tgetnum/tgetflag/tgoto/tputs）取光标/
 * 清屏/颜色能力。这里提供一份固定的 xterm-256color 表，tgetent 对任何终端名
 * 都返回成功，未知名字回退到同一份能力（不至于让交互式 shell 直接放弃 ZLE）。
 *
 * 不支持参数化能力的 `%d` 直接输出：zsh 只对 cm/ch/AF/AB 走 tgoto/tparm。
 */
#include <stddef.h>
#include <string.h>

struct tcap {
	const char *id;
	const char *val; /* 字符串能力 */
	int num;         /* 数字能力，-1 表示不是数字 */
	int flag;        /* 布尔能力，-1 表示不是布尔 */
};

/* 顺序无关；查表线性扫描，表很小。 */
static const struct tcap caps[] = {
    {"am", 0, -1, 0},
    {"xn", 0, -1, 0},
    {"li", 0, 24, -1},
    {"co", 0, 80, -1},
    {"Co", 0, 256, -1},
    {"cl", "\033[H\033[2J", -1, -1},
    {"ce", "\033[K", -1, -1},
    {"cd", "\033[J", -1, -1},
    {"cm", "\033[%i%d;%dH", -1, -1},
    {"up", "\033[A", -1, -1},
    {"do", "\033[B", -1, -1},
    {"nd", "\033[C", -1, -1},
    {"le", "\b", -1, -1},
    {"bc", "\b", -1, -1},
    {"RI", "\033[C", -1, -1},
    {"LE", "\b", -1, -1},
    {"UP", "\033[A", -1, -1},
    {"DO", "\033[B", -1, -1},
    {"dc", "\033[P", -1, -1},
    {"DC", "\033[%dP", -1, -1},
    {"ic", "\033[@", -1, -1},
    {"IC", "\033[%d@", -1, -1},
    {"al", "\033[L", -1, -1},
    {"dl", "\033[M", -1, -1},
    {"ta", "\t", -1, -1},
    {"md", "\033[1m", -1, -1},
    {"mh", "\033[2m", -1, -1},
    {"mk", "\033[8m", -1, -1},
    {"so", "\033[7m", -1, -1},
    {"us", "\033[4m", -1, -1},
    {"me", "\033[0m", -1, -1},
    {"se", "\033[27m", -1, -1},
    {"ue", "\033[24m", -1, -1},
    {"ch", "\033[%i%dG", -1, -1},
    {"ku", "\033OA", -1, -1},
    {"kd", "\033OB", -1, -1},
    {"kl", "\033OD", -1, -1},
    {"kr", "\033OC", -1, -1},
    {"k1", "\033OP", -1, -1},
    {"k2", "\033OQ", -1, -1},
    {"k3", "\033OR", -1, -1},
    {"k4", "\033OS", -1, -1},
    {"k5", "\033[15~", -1, -1},
    {"k6", "\033[17~", -1, -1},
    {"k7", "\033[18~", -1, -1},
    {"k8", "\033[19~", -1, -1},
    {"k9", "\033[20~", -1, -1},
    {"k;", "\033[21~", -1, -1},
    {"sc", "\0337", -1, -1},
    {"rc", "\0338", -1, -1},
    {"AF", "\033[3%dm", -1, -1},
    {"AB", "\033[4%dm", -1, -1},
    {"op", "\033[39;49m", -1, -1},
    {"vi", "\033[?25l", -1, -1},
    {"ve", "\033[?25h", -1, -1},
    {"vb", "\033[?5h\033[?5l", -1, -1},
    {"bl", "\a", -1, -1},
};

static const struct tcap *lookup(const char *id) {
	if (id == 0)
		return 0;
	for (unsigned i = 0; i < sizeof(caps) / sizeof(caps[0]); i++) {
		const char *a = caps[i].id;
		const char *b = id;
		while (*a && *a == *b) {
			a++;
			b++;
		}
		if (*a == '\0' && *b == '\0')
			return &caps[i];
	}
	return 0;
}

int tgetent(char *bp, const char *name) {
	(void)bp;
	(void)name;
	/* 返回 1 = 成功（termcap 约定 1/0/-1）。 */
	return 1;
}

int tgetnum(char *id) {
	const struct tcap *c = lookup(id);
	return c ? c->num : -1;
}

int tgetflag(char *id) {
	const struct tcap *c = lookup(id);
	return c ? c->flag : 0;
}

char *tgetstr(char *id, char **area) {
	const struct tcap *c = lookup(id);
	if (c == 0 || c->val == 0)
		return 0;
	if (area != 0 && *area != 0) {
		char *dst = *area;
		size_t n = strlen(c->val) + 1;
		memcpy(dst, c->val, n);
		*area = dst + n;
		return dst;
	}
	return (char *)c->val;
}

/* ---------------- tgoto / tparm ---------------- */

static char outbuf[128];

static int emit_num(char *out, int v) {
	char tmp[12];
	int n = 0;
	if (v < 0) {
		out[0] = '-';
		return 1 + emit_num(out + 1, -v);
	}
	do {
		tmp[n++] = (char)('0' + v % 10);
		v /= 10;
	} while (v != 0);
	for (int i = 0; i < n; i++)
		out[i] = tmp[n - 1 - i];
	return n;
}

/* 兼容 termcap/terminfo 的常用 % 展开。params 不足时按 0。 */
static char *expand(const char *cap, const int *params, int nparams, int add1) {
	char *o = outbuf;
	const char *p = cap;
	int p1 = nparams > 0 ? params[0] : 0;
	int p2 = nparams > 1 ? params[1] : 0;
	if (add1) {
		p1++;
		p2++;
	}
	while (*p) {
		if (*p != '%') {
			*o++ = *p++;
			continue;
		}
		p++;
		switch (*p) {
		case '%':
			*o++ = '%';
			p++;
			break;
		case 'i':
			p1++;
			p2++;
			p++;
			break;
		case 'r':
			{
				int t = p1;
				p1 = p2;
				p2 = t;
			}
			p++;
			break;
		case 'd':
			o += emit_num(o, p1);
			p++;
			break;
		case '2':
		case '3':
			{
				char tmp[8];
				int n = emit_num(tmp, p1);
				while (n < 2)
					tmp[n++] = '0';
				/* 右对齐：%3 补到 3 位 */
				int want = (*p == '3') ? 3 : 2;
				int pad = want - (n > want ? want : n);
				for (int i = 0; i < pad; i++)
					*o++ = ' ';
				for (int i = 0; i < (n > want ? want : n); i++)
					*o++ = tmp[i];
			}
			p++;
			break;
		case '+':
			p++;
			if (*p)
				*o++ = (char)(p1 + *p++);
			break;
		case '>':
			p++;
			if (*p) {
				int lim = (unsigned char)*p++;
				if (*p) {
					int off = (unsigned char)*p++;
					if (p1 > lim)
						p1 += off;
				}
			}
			break;
		case 'n':
			p1 ^= 0140;
			p2 ^= 0140;
			p++;
			break;
		case 'B':
			p1 = (p1 / 10) * 16 + p1 % 10;
			p++;
			break;
		case 'D':
			p1 -= 2 * (p1 % 16);
			p++;
			break;
		case 'p':
			p++;
			{
				int idx = 0;
				if (*p >= '1' && *p <= '9')
					idx = *p++ - '1';
				int v = idx < nparams ? params[idx] : 0;
				if (add1 && (idx == 0 || idx == 1) && *p != 'c')
					v++;
				if (*p == 'd') {
					o += emit_num(o, v);
					p++;
				} else if (*p == 'c') {
					*o++ = (char)v;
					p++;
				}
			}
			break;
		case '\0':
			*o++ = '%';
			break;
		default:
			*o++ = '%';
			*o++ = *p++;
			break;
		}
	}
	*o = '\0';
	return outbuf;
}

char *tgoto(const char *cap, int col, int row) {
	int params[2];
	params[0] = col;
	params[1] = row;
	return expand(cap, params, 2, 0);
}

char *tparm(const char *cap, long p1, long p2, long p3, long p4, long p5,
    long p6, long p7, long p8, long p9) {
	int params[9] = {(int)p1, (int)p2, (int)p3, (int)p4, (int)p5,
	    (int)p6, (int)p7, (int)p8, (int)p9};
	return expand(cap, params, 9, 0);
}

int tputs(const char *cp, int affcnt, int (*outc)(int)) {
	(void)affcnt;
	if (cp == 0 || outc == 0)
		return -1;
	while (*cp) {
		/* 跳过 termcap 的 $<..> 填充说明。 */
		if (cp[0] == '$' && cp[1] == '<') {
			cp += 2;
			while (*cp && *cp != '>')
				cp++;
			if (*cp)
				cp++;
			continue;
		}
		outc((unsigned char)*cp++);
	}
	return 0;
}
