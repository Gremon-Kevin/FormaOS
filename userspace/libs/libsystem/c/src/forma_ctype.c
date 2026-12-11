/* FormaOS C 运行时：C locale 的 <ctype.h> 实现。
 *
 * 为什么不用 FreeBSD 的 isctype.c：它依赖 xlocale/rune 表
 * （__sbistype/__sbmaskrune、_CurrentRuneLocale），属于 P3 的
 * locale 工作；C locale 语义固定且只有 128 个字符，直接实现更可控。
 */
#include <ctype.h>
#include <stdio.h>

static int
__c(unsigned char c)
{
	return (int)c;
}

int
isascii(int c)
{
	return ((c & ~0x7f) == 0);
}

int
isalpha(int c)
{
	return (__c(c) >= 'A' && __c(c) <= 'Z') || (__c(c) >= 'a' && __c(c) <= 'z');
}

int
isdigit(int c)
{
	return (__c(c) >= '0' && __c(c) <= '9');
}

int
isalnum(int c)
{
	return (isalpha(c) || isdigit(c));
}

int
isspace(int c)
{
	switch (__c(c)) {
	case ' ':
	case '\t':
	case '\n':
	case '\v':
	case '\f':
	case '\r':
		return (1);
	default:
		return (0);
	}
}

int
isblank(int c)
{
	return (__c(c) == ' ' || __c(c) == '\t');
}

int
iscntrl(int c)
{
	return (__c(c) < 0x20 || __c(c) == 0x7f);
}

int
isgraph(int c)
{
	return (__c(c) > 0x20 && __c(c) < 0x7f);
}

int
isprint(int c)
{
	return (__c(c) >= 0x20 && __c(c) < 0x7f);
}

int
ispunct(int c)
{
	return (isgraph(c) && !isalnum(c));
}

int
islower(int c)
{
	return (__c(c) >= 'a' && __c(c) <= 'z');
}

int
isupper(int c)
{
	return (__c(c) >= 'A' && __c(c) <= 'Z');
}

int
isxdigit(int c)
{
	return (isdigit(c) || (__c(c) >= 'a' && __c(c) <= 'f') ||
	    (__c(c) >= 'A' && __c(c) <= 'F'));
}

int
tolower(int c)
{
	/* C 标准允许实参为 EOF；此时必须原样返回（libc++ 的 tzdb 解析器依赖
	 * tolower(EOF) == EOF 判断输入结束，否则会把 EOF 当成 0xff）。 */
	if (c == EOF)
		return EOF;
	return (isupper(c) ? __c(c) + ('a' - 'A') : __c(c));
}

int
toupper(int c)
{
	if (c == EOF)
		return EOF;
	return (islower(c) ? __c(c) - ('a' - 'A') : __c(c));
}

int
toascii(int c)
{
	return (c & 0x7f);
}

int
digittoint(int c)
{
	if (__c(c) >= '0' && __c(c) <= '9')
		return (__c(c) - '0');
	if (__c(c) >= 'a' && __c(c) <= 'f')
		return (__c(c) - 'a' + 10);
	if (__c(c) >= 'A' && __c(c) <= 'F')
		return (__c(c) - 'A' + 10);
	return (0);
}
