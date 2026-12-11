/* FormaOS C 运行时：<stdlib.h> 的算法与数值转换（P2）。
 *
 * 内容：qsort/bsearch、strtol/strtoul/strtoll/strtoull、atoi/atol/atoll、
 * abs/labs/llabs、div/ldiv/lldiv、rand/srand。
 *
 * malloc/calloc/realloc/free/exit/getenv 由 libsystem 的 Rust 部分提供，
 * 这里只声明使用，不重复实现（AGENTS.md 的单一职责要求）。
 */
#include <ctype.h>
#include <errno.h>
#include <limits.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

void *malloc(size_t);
void free(void *);

/* ------------------------------------------------------------------ qsort */

static void byte_swap(char *a, char *b, size_t size) {
	if (a == b)
		return;
	while (size-- > 0) {
		char tmp = *a;
		*a++ = *b;
		*b++ = tmp;
	}
}

static void insertion_sort(char *base, size_t n, size_t size,
    int (*cmp)(const void *, const void *)) {
	for (size_t i = 1; i < n; i++) {
		char *cur = base + i * size;
		size_t j = i;
		while (j > 0) {
			char *prev = base + (j - 1) * size;
			if (cmp(prev, cur) <= 0)
				break;
			byte_swap(prev, cur, size);
			cur = prev;
			j--;
		}
	}
}

static void qsort_range(char *base, size_t n, size_t size,
    int (*cmp)(const void *, const void *)) {
	while (n > 8) {
		/* 三数取中：首、中、尾 排序后取中值作枢轴。 */
		char *first = base;
		char *mid = base + (n / 2) * size;
		char *last = base + (n - 1) * size;
		if (cmp(first, mid) > 0)
			byte_swap(first, mid, size);
		if (cmp(first, last) > 0)
			byte_swap(first, last, size);
		if (cmp(mid, last) > 0)
			byte_swap(mid, last, size);
		byte_swap(mid, base + (n - 2) * size, size);
		char *pivot = base + (n - 2) * size;
		size_t i = 0;
		size_t j = n - 2;
		for (;;) {
			while (cmp(base + (++i) * size, pivot) < 0)
				;
			while (j > 0 && cmp(base + (--j) * size, pivot) > 0)
				;
			if (i >= j)
				break;
			byte_swap(base + i * size, base + j * size, size);
		}
		byte_swap(base + i * size, pivot, size);
		/* 先递归较小的一半，循环处理较大的一半（栈深 O(log n)）。 */
		size_t left = i;
		size_t right = n - i - 1;
		if (left < right) {
			qsort_range(base, left, size, cmp);
			base += (i + 1) * size;
			n = right;
		} else {
			qsort_range(base + (i + 1) * size, right, size, cmp);
			n = left;
		}
	}
	if (n > 1)
		insertion_sort(base, n, size, cmp);
}

void qsort(void *base, size_t nmemb, size_t size,
    int (*cmp)(const void *, const void *)) {
	if (base == NULL || cmp == NULL || size == 0 || nmemb < 2)
		return;
	qsort_range(base, nmemb, size, cmp);
}

void *bsearch(const void *key, const void *base, size_t nmemb, size_t size,
    int (*cmp)(const void *, const void *)) {
	if (key == NULL || base == NULL || cmp == NULL || size == 0)
		return NULL;
	size_t lo = 0;
	size_t hi = nmemb;
	while (lo < hi) {
		size_t mid = lo + (hi - lo) / 2;
		const char *elem = (const char *)base + mid * size;
		int order = cmp(key, elem);
		if (order == 0)
			return (void *)elem;
		if (order < 0)
			hi = mid;
		else
			lo = mid + 1;
	}
	return NULL;
}

/* -------------------------------------------------------------- strtol 家族 */

/*
 * 统一实现：返回幅值，*neg 给出符号，*consumed 给出是否吃到了数字。
 * 溢出时设置 errno = ERANGE 并返回 ULLONG_MAX（调用方再按宽度饱和）。
 */
static unsigned long long parse_unsigned(const char *nptr, char **endptr, int base,
    int *neg, int *overflow) {
	const char *s = nptr;
	*neg = 0;
	*overflow = 0;
	while (*s == ' ' || *s == '\t' || *s == '\n' || *s == '\v' || *s == '\f' ||
	    *s == '\r')
		s++;
	if (*s == '-') {
		*neg = 1;
		s++;
	} else if (*s == '+') {
		s++;
	}
	if (base == 0 || base == 16) {
		if (s[0] == '0' && (s[1] == 'x' || s[1] == 'X') && isxdigit((unsigned char)s[2])) {
			s += 2;
			base = 16;
		} else if (base == 0) {
			base = s[0] == '0' ? 8 : 10;
		}
	} else if (base < 2 || base > 36) {
		errno = EINVAL;
		if (endptr != NULL)
			*endptr = (char *)nptr;
		return 0;
	}

	unsigned long long value = 0;
	int any = 0;
	for (;; s++) {
		int digit;
		unsigned char c = (unsigned char)*s;
		if (c >= '0' && c <= '9')
			digit = c - '0';
		else if (c >= 'a' && c <= 'z')
			digit = c - 'a' + 10;
		else if (c >= 'A' && c <= 'Z')
			digit = c - 'A' + 10;
		else
			break;
		if (digit >= base)
			break;
		any = 1;
		if (value > (ULLONG_MAX - (unsigned)digit) / (unsigned)base) {
			*overflow = 1;
			value = ULLONG_MAX;
			/* 继续吃掉剩余数字（标准要求 endptr 指向最后一个合法数字之后）。 */
			continue;
		}
		value = value * (unsigned)base + (unsigned)digit;
	}
	if (endptr != NULL)
		*endptr = (char *)(any ? s : nptr);
	if (*overflow)
		errno = ERANGE;
	return value;
}

unsigned long long strtoull(const char *nptr, char **endptr, int base) {
	int neg, overflow;
	unsigned long long v = parse_unsigned(nptr, endptr, base, &neg, &overflow);
	if (neg)
		v = (unsigned long long)(-(long long)v);
	return v;
}

unsigned long strtoul(const char *nptr, char **endptr, int base) {
	int neg, overflow;
	unsigned long long v = parse_unsigned(nptr, endptr, base, &neg, &overflow);
	if (v > ULONG_MAX && !overflow) {
		errno = ERANGE;
		return ULONG_MAX;
	}
	if (neg)
		v = (unsigned long long)(-(long long)v);
	return (unsigned long)v;
}

long long strtoll(const char *nptr, char **endptr, int base) {
	int neg, overflow;
	unsigned long long v = parse_unsigned(nptr, endptr, base, &neg, &overflow);
	if (neg) {
		if (v > (unsigned long long)LLONG_MAX + 1ULL) {
			errno = ERANGE;
			return LLONG_MIN;
		}
		return (long long)(-(long long)(v - 1ULL)) - 1;
	}
	if (v > (unsigned long long)LLONG_MAX) {
		errno = ERANGE;
		return LLONG_MAX;
	}
	return (long long)v;
}

long strtol(const char *nptr, char **endptr, int base) {
	long long v = strtoll(nptr, endptr, base);
	if (v > LONG_MAX) {
		errno = ERANGE;
		return LONG_MAX;
	}
	if (v < LONG_MIN) {
		errno = ERANGE;
		return LONG_MIN;
	}
	return (long)v;
}

int atoi(const char *nptr) {
	return (int)strtol(nptr, NULL, 10);
}

long atol(const char *nptr) {
	return strtol(nptr, NULL, 10);
}

long long atoll(const char *nptr) {
	return strtoll(nptr, NULL, 10);
}

/* ------------------------------------------------------------- 整数工具 */

int abs(int j) {
	return j < 0 ? -j : j;
}

long labs(long j) {
	return j < 0 ? -j : j;
}

long long llabs(long long j) {
	return j < 0 ? -j : j;
}

div_t div(int num, int den) {
	div_t r;
	r.quot = num / den;
	r.rem = num % den;
	return r;
}

ldiv_t ldiv(long num, long den) {
	ldiv_t r;
	r.quot = num / den;
	r.rem = num % den;
	return r;
}

lldiv_t lldiv(long long num, long long den) {
	lldiv_t r;
	r.quot = num / den;
	r.rem = num % den;
	return r;
}

/* ---------------------------------------------------------------- rand */

static unsigned long long rand_state = 1;

void srand(unsigned int seed) {
	rand_state = seed;
}

int rand(void) {
	/* POSIX 例子里的 LCG（结果非负且 RAND_MAX 以内）。 */
	rand_state = rand_state * 1103515245ULL + 12345ULL;
	return (int)((rand_state >> 16) & 0x7fffffff);
}

/* malloc 层的溢出安全 realloc（C23/POSIX 2024 的 reallocarray）。 */
void *reallocarray(void *ptr, size_t nmemb, size_t size) {
	if (size != 0 && nmemb > (size_t)-1 / size) {
		errno = ENOMEM;
		return NULL;
	}
	return realloc(ptr, nmemb * size);
}
