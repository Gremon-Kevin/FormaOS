/* forma_collate.c —— UCA (DUCET) 排序 / 排序键。
 *
 * 数据表由 tools/gen_collation_tables.py 从 third_party/uca/allkeys.txt
 * 生成（Unicode 16.0.0，Unicode Terms of Use）。运行时按 UCA 的主/次/三级
 * 权重比较；C 与 C.UTF-8 保持传统的字节/码位比较（glibc 行为一致）。
 *
 * 少量 tailoring（sv/da/nb 的 å ä ö æ ø 排在 z 之后、es 的 ñ 作为独立
 * 字母排在 n 之后）也由生成器写进同一张表。
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#include "collate.h"
#include "forma_collation_tables.h"
#include "forma_locale_priv.h"

#define COLL_END (-1)

/* ---------------- 权重查询 ---------------- */

static const coll_entry *find_entry(uint32_t cp) {
	size_t lo = 0, hi = COLL_ENTRY_COUNT;
	while (lo < hi) {
		size_t mid = (lo + hi) / 2;
		if (cp < coll_table[mid].cp)
			hi = mid;
		else if (cp > coll_table[mid].cp)
			lo = mid + 1;
		else
			return &coll_table[mid];
	}
	return NULL;
}

static const coll_contraction *find_contraction(uint32_t a, uint32_t b) {
	size_t lo = 0, hi = COLL_CONTRACTION_COUNT;
	while (lo < hi) {
		size_t mid = (lo + hi) / 2;
		const coll_contraction *c = &coll_contractions[mid];
		if (a < c->cp0 || (a == c->cp0 && b < c->cp1))
			hi = mid;
		else if (a > c->cp0 || (a == c->cp0 && b > c->cp1))
			lo = mid + 1;
		else
			return c;
	}
	return NULL;
}

static int is_han(uint32_t cp) {
	return (cp >= 0x3400 && cp <= 0x4DBF) ||
	       (cp >= 0x4E00 && cp <= 0x9FFF) ||
	       (cp >= 0x20000 && cp <= 0x3FFFF);
}

static coll_ce implicit_ce(uint32_t cp) {
	uint16_t base = is_han(cp) ? 0xFB40 : 0xFBC0;
	for (unsigned i = 0; i < COLL_IMPLICIT_COUNT; i++) {
		if (cp >= coll_implicit[i].lo && cp <= coll_implicit[i].hi) {
			base = coll_implicit[i].base;
			break;
		}
	}
	coll_ce ce;
	ce.p = (uint16_t)(base + (cp >> 15));
	ce.s = (uint16_t)((cp & 0x7FFF) | 0x8000);
	ce.t = 0x0002;
	return ce;
}

static uint16_t remap_primary(const struct coll_tailor *tl, uint16_t p) {
	if (tl == NULL || tl->nremap == 0)
		return p;
	for (int i = (int)tl->nremap - 1; i >= 0; i--) {
		if (p >= tl->remap[i].from) {
			int v = (int)p + (int)tl->remap[i].delta;
			return v > 0xFFFF ? 0xFFFF : (uint16_t)v;
		}
	}
	return p;
}

static uint16_t override_primary(const struct coll_tailor *tl, uint32_t cp) {
	if (tl == NULL)
		return 0;
	for (unsigned i = 0; i < tl->novr; i++) {
		if (tl->ovr[i].cp == cp)
			return tl->ovr[i].primary;
	}
	return 0;
}

/* ---------------- 输入迭代（UTF-8 / wchar_t） ---------------- */

static int utf8_decode(const char **sp, uint32_t *out) {
	const unsigned char *s = (const unsigned char *)*sp;
	unsigned c = s[0];
	if (c == 0)
		return 0;
	if (c < 0x80) {
		*out = c;
		*sp += 1;
		return 1;
	}
	int n;
	uint32_t v;
	if ((c & 0xE0) == 0xC0) {
		n = 1;
		v = c & 0x1F;
	} else if ((c & 0xF0) == 0xE0) {
		n = 2;
		v = c & 0x0F;
	} else if ((c & 0xF8) == 0xF0) {
		n = 3;
		v = c & 0x07;
	} else {
		*out = 0xFFFD;
		*sp += 1;
		return 1;
	}
	for (int i = 1; i <= n; i++) {
		if ((s[i] & 0xC0) != 0x80) {
			*out = 0xFFFD;
			*sp += 1;
			return 1;
		}
		v = (v << 6) | (s[i] & 0x3F);
	}
	*sp += n + 1;
	*out = v;
	return 1;
}

struct coll_iter {
	const char *s;
	const wchar_t *w;
	int wide;
	const struct coll_tailor *tl;
	int has_pending;
	uint32_t pending;
	uint32_t pos;
	unsigned left;
	int use_imp;
	coll_ce imp;
	uint16_t ovr;
};

static void iter_init(struct coll_iter *it, const void *str, int wide,
    const struct coll_tailor *tl) {
	memset(it, 0, sizeof(*it));
	it->wide = wide;
	it->tl = tl;
	if (wide)
		it->w = (const wchar_t *)str;
	else
		it->s = (const char *)str;
}

static int iter_next_cp(struct coll_iter *it) {
	if (it->has_pending) {
		it->has_pending = 0;
		return (int)it->pending;
	}
	if (it->wide) {
		uint32_t c = (uint32_t)*it->w;
		if (c == 0)
			return COLL_END;
		it->w++;
		return (int)c;
	}
	uint32_t cp;
	if (!utf8_decode(&it->s, &cp))
		return COLL_END;
	return (int)cp;
}

static void iter_push(struct coll_iter *it, uint32_t cp) {
	it->pending = cp;
	it->has_pending = 1;
}

static void iter_load(struct coll_iter *it, uint32_t off_len) {
	it->pos = off_len >> 8;
	it->left = off_len & 0xFF;
	it->use_imp = 0;
}

static void iter_begin(struct coll_iter *it, uint32_t cp) {
	int c1 = iter_next_cp(it);
	if (c1 >= 0) {
		const coll_contraction *c = find_contraction(cp, (uint32_t)c1);
		if (c != NULL) {
			iter_load(it, c->off_len);
			it->ovr = override_primary(it->tl, cp);
			return;
		}
		iter_push(it, (uint32_t)c1);
	}
	const coll_entry *e = find_entry(cp);
	if (e != NULL) {
		iter_load(it, e->off_len);
	} else {
		it->imp = implicit_ce(cp);
		it->left = 1;
		it->use_imp = 1;
	}
	it->ovr = override_primary(it->tl, cp);
}

/* 返回某级的下一个非零权重；结束返回 COLL_END。 */
static int next_weight(struct coll_iter *it, int level) {
	for (;;) {
		if (it->left == 0) {
			int cp = iter_next_cp(it);
			if (cp < 0)
				return COLL_END;
			iter_begin(it, (uint32_t)cp);
			if (it->left == 0)
				continue;
		}
		coll_ce ce;
		if (it->use_imp) {
			ce = it->imp;
			it->use_imp = 0;
		} else {
			ce = coll_ce_pool[it->pos++];
		}
		it->left--;
		uint16_t v;
		if (level == 0) {
			v = ce.p;
			if (v != 0) {
				if (it->ovr != 0) {
					v = it->ovr;
					it->ovr = 0;
				} else {
					v = remap_primary(it->tl, v);
				}
			}
		} else {
			v = level == 1 ? ce.s : ce.t;
		}
		if (v != 0)
			return (int)v;
	}
}

static int coll_compare(const void *a, int wide_a, const void *b, int wide_b,
    const struct coll_tailor *tl) {
	for (int level = 0; level < 3; level++) {
		struct coll_iter ia, ib;
		iter_init(&ia, a, wide_a, tl);
		iter_init(&ib, b, wide_b, tl);
		for (;;) {
			int va = next_weight(&ia, level);
			int vb = next_weight(&ib, level);
			if (va != vb)
				return va < vb ? -1 : 1;
			if (va == COLL_END)
				break;
		}
	}
	return 0;
}

/* ---------------- 公开排序入口 ---------------- */

int __forma_strcoll_locale(const char *a, const char *b, locale_t loc) {
	if (__forma_collate_is_c(loc)) {
		while (*a != '\0' && *a == *b) {
			a++;
			b++;
		}
		return (int)(unsigned char)*a - (int)(unsigned char)*b;
	}
	return coll_compare(a, 0, b, 0, __forma_tailor_of(loc));
}

int strcoll(const char *a, const char *b) {
	return __forma_strcoll_locale(a, b, NULL);
}

int __forma_wcscoll_locale(const wchar_t *a, const wchar_t *b, locale_t loc) {
	if (__forma_collate_is_c(loc)) {
		while (*a != 0 && *a == *b) {
			a++;
			b++;
		}
		return (int)*a - (int)*b;
	}
	return coll_compare(a, 1, b, 1, __forma_tailor_of(loc));
}

int wcscoll(const wchar_t *a, const wchar_t *b) {
	return __forma_wcscoll_locale(a, b, NULL);
}

/* 排序键编码：
 *   原始字节 b -> 0..1: {0x02, b+1}；2..253: {b+1}；254..255: {0xFF, b}
 *   级别分隔: 0x01；结束: NUL。
 * 这样键里没有 0x00/0x01 以外的“小字节”，strcmp 的字节序与权重序一致。 */
struct key_sink {
	char *dst;
	size_t cap;
	size_t len;
};

static void key_byte(struct key_sink *k, unsigned b) {
	if (k->dst != NULL && k->len + 1 < k->cap)
		k->dst[k->len] = (char)b;
	k->len++;
}

static void key_raw(struct key_sink *k, unsigned b) {
	if (b <= 1) {
		key_byte(k, 0x02);
		key_byte(k, b + 1);
	} else if (b >= 254) {
		key_byte(k, 0xFF);
		key_byte(k, b);
	} else {
		key_byte(k, b + 1);
	}
}

static void key_weight(struct key_sink *k, unsigned w) {
	key_raw(k, (w >> 8) & 0xFF);
	key_raw(k, w & 0xFF);
}

size_t __forma_strxfrm_locale(char *__restrict dst, const char *__restrict src,
    size_t n, locale_t loc) {
	if (__forma_collate_is_c(loc)) {
		size_t len = 0;
		while (src[len])
			len++;
		if (n != 0) {
			size_t copy = len < n - 1 ? len : n - 1;
			for (size_t i = 0; i < copy; i++)
				dst[i] = src[i];
			dst[copy] = '\0';
		}
		return len;
	}
	struct key_sink k = {dst, n, 0};
	const struct coll_tailor *tl = __forma_tailor_of(loc);
	for (int level = 0; level < 3; level++) {
		struct coll_iter it;
		iter_init(&it, src, 0, tl);
		int v;
		while ((v = next_weight(&it, level)) != COLL_END)
			key_weight(&k, (unsigned)v);
		if (level != 2)
			key_byte(&k, 0x01);
	}
	if (dst != NULL && n != 0)
		dst[k.len < n - 1 ? k.len : n - 1] = '\0';
	return k.len;
}

size_t strxfrm(char *__restrict dst, const char *__restrict src, size_t n) {
	return __forma_strxfrm_locale(dst, src, n, NULL);
}

struct wkey_sink {
	wchar_t *dst;
	size_t cap;
	size_t len;
};

static void wkey_put(struct wkey_sink *k, wchar_t v) {
	if (k->dst != NULL && k->len + 1 < k->cap)
		k->dst[k->len] = v;
	k->len++;
}

size_t __forma_wcsxfrm_locale(wchar_t *__restrict dst,
    const wchar_t *__restrict src, size_t n, locale_t loc) {
	if (__forma_collate_is_c(loc)) {
		size_t len = 0;
		while (src[len])
			len++;
		if (n != 0) {
			size_t copy = len < n - 1 ? len : n - 1;
			for (size_t i = 0; i < copy; i++)
				dst[i] = src[i];
			dst[copy] = 0;
		}
		return len;
	}
	struct wkey_sink k = {dst, n, 0};
	const struct coll_tailor *tl = __forma_tailor_of(loc);
	for (int level = 0; level < 3; level++) {
		struct coll_iter it;
		iter_init(&it, src, 1, tl);
		int v;
		while ((v = next_weight(&it, level)) != COLL_END)
			wkey_put(&k, (wchar_t)((unsigned)v + 1));
		if (level != 2)
			wkey_put(&k, 1);
	}
	if (dst != NULL && n != 0)
		dst[k.len < n - 1 ? k.len : n - 1] = 0;
	return k.len;
}

size_t wcsxfrm(wchar_t *__restrict dst, const wchar_t *__restrict src,
    size_t n) {
	return __forma_wcsxfrm_locale(dst, src, n, NULL);
}

/* ---------------- tailoring 查找 ---------------- */

const struct coll_tailor *__forma_tailor_by_name(const char *name) {
	if (name == NULL || strcmp(name, "root") == 0)
		return NULL;
	for (size_t i = 0; i < COLL_TAILOR_COUNT; i++) {
		const char *a = coll_tailors[i]->name;
		const char *b = name;
		while (*a != '\0' && *a == *b) {
			a++;
			b++;
		}
		if (*a == '\0' && *b == '\0')
			return coll_tailors[i];
	}
	return NULL;
}
