/* FormaOS C 运行时：stdio 的流核心（P1/P2）。
 *
 * 设计要点（见 0010 §8）：
 *   - 每个流自带缓冲，`_base` 是我们自己维护的逻辑偏移，不依赖 lseek，
 *     因此管道/TTY 上 ftell 也不乱（不可 seek 的流仍返回累计字节数）。
 *   - 不做流级加锁：P1/P2 的使用者是单线程工具；多线程写同一流的行为与
 *     C 标准一样未定义。若后续需要，只在这里加一把全局递归锁即可。
 *   - `exit()` 由 libsystem 的 Rust 侧提供；本文件导出 __forma_stdio_exit，
 *     由它在真正退出前调用，保证 printf 缓冲区落盘。
 */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define MAX_STREAMS 64

static unsigned char stdin_buf[BUFSIZ];
static unsigned char stdout_buf[BUFSIZ];
static unsigned char stderr_buf[1];

static FILE stdin_file = {
    ._fd = 0,
    ._flags = __SRD | __SLBF,
    ._unget = -1,
    ._buf = stdin_buf,
    ._cap = sizeof(stdin_buf),
    ._len = 0,
    ._pos = 0,
    ._base = 0,
    ._owns = 0,
    ._last = 0,
};
static FILE stdout_file = {
    ._fd = 1,
    ._flags = __SWR,
    ._unget = -1,
    ._buf = stdout_buf,
    ._cap = sizeof(stdout_buf),
    ._len = 0,
    ._pos = 0,
    ._base = 0,
    ._owns = 0,
    ._last = 0,
};
static FILE stderr_file = {
    ._fd = 2,
    ._flags = __SWR | __SNBF,
    ._unget = -1,
    ._buf = stderr_buf,
    ._cap = sizeof(stderr_buf),
    ._len = 0,
    ._pos = 0,
    ._base = 0,
    ._owns = 0,
    ._last = 0,
};

FILE *stdin = &stdin_file;
FILE *stdout = &stdout_file;
FILE *stderr = &stderr_file;

static FILE *open_streams[MAX_STREAMS];

static void register_stream(FILE *fp) {
	for (int i = 0; i < MAX_STREAMS; i++) {
		if (open_streams[i] == fp)
			return; /* freopen 会重复登记同一个流 */
	}
	for (int i = 0; i < MAX_STREAMS; i++) {
		if (open_streams[i] == NULL) {
			open_streams[i] = fp;
			return;
		}
	}
}

static void unregister_stream(FILE *fp) {
	for (int i = 0; i < MAX_STREAMS; i++) {
		if (open_streams[i] == fp) {
			open_streams[i] = NULL;
			return;
		}
	}
}

static int write_all(int fd, const unsigned char *data, size_t len) {
	size_t done = 0;
	while (done < len) {
		ssize_t n = write(fd, data + done, len - done);
		if (n < 0) {
			if (errno == EINTR)
				continue;
			return -1;
		}
		if (n == 0) {
			errno = EIO;
			return -1;
		}
		done += (size_t)n;
	}
	return 0;
}

/* 第一次写之前判定缓冲模式：交互设备按行缓冲（C 标准要求）。 */
static void pick_buffering(FILE *fp, int fd, const char *mode) {
	if (fp->_flags & (__SLBF | __SNBF))
		return;
	if (mode != NULL) {
		/* fopen 的流：显式 mode 决定，但交互设备仍应行缓冲。 */
		if (isatty(fd) > 0)
			fp->_flags |= __SLBF;
		return;
	}
	if (isatty(fd) > 0)
		fp->_flags |= __SLBF;
}

static int flush_write(FILE *fp) {
	if (!(fp->_flags & (__SWR | __SRW)) || fp->_pos == 0)
		return 0;
	if (fp->_flags & __SAPP) {
		off_t end = lseek(fp->_fd, 0, SEEK_END);
		if (end >= 0)
			fp->_base = end;
	}
	if (write_all(fp->_fd, fp->_buf, fp->_pos) < 0) {
		fp->_flags |= __SERR;
		fp->_pos = 0;
		return EOF;
	}
	fp->_base += (off_t)fp->_pos;
	fp->_pos = 0;
	return 0;
}

/* 读侧：把内核里的一段数据填进缓冲；返回 1 表示有数据，0 表示 EOF，-1 出错。 */
static int fill_read(FILE *fp) {
	if (fp->_unget >= 0) {
		fp->_buf[0] = (unsigned char)fp->_unget;
		fp->_unget = -1;
		fp->_base -= 1;
		fp->_len = 1;
		fp->_pos = 0;
		return 1;
	}
	fp->_base += (off_t)fp->_len;
	fp->_len = 0;
	fp->_pos = 0;
	for (;;) {
		ssize_t n = read(fp->_fd, fp->_buf, fp->_cap);
		if (n < 0) {
			if (errno == EINTR)
				continue;
			if (errno != ESPIPE && errno != ENOTTY)
				fp->_flags |= __SERR;
			return -1;
		}
		if (n == 0) {
			fp->_flags |= __SEOF;
			return 0;
		}
		fp->_len = (size_t)n;
		return 1;
	}
}

int fflush(FILE *fp) {
	if (fp == NULL) {
		int result = 0;
		for (int i = 0; i < MAX_STREAMS; i++) {
			if (open_streams[i] != NULL && flush_write(open_streams[i]) == EOF)
				result = EOF;
		}
		if (flush_write(&stderr_file) == EOF)
			result = EOF;
		return result;
	}
	if (fp->_flags & __SRD) {
		/* 输入流的 fflush 语义：丢弃未消费的缓冲（POSIX）。 */
		fp->_base += (off_t)fp->_len;
		fp->_len = 0;
		fp->_pos = 0;
		fp->_unget = -1;
		return 0;
	}
	return flush_write(fp);
}

/* 退出前由 libsystem 的 exit() 调用（见 0010：唯一 exit 入口的扩展）。 */
void __forma_stdio_exit(void) {
	(void)fflush(NULL);
}

static int need_flush_line(FILE *fp, const unsigned char *data, size_t len) {
	if (!(fp->_flags & __SLBF))
		return 0;
	for (size_t i = len; i > 0; i--) {
		if (data[i - 1] == '\n')
			return 1;
	}
	return 0;
}

size_t fwrite(const void *ptr, size_t size, size_t nmemb, FILE *fp) {
	if (size == 0 || nmemb == 0)
		return 0;
	if (fp == NULL || !(fp->_flags & (__SWR | __SRW))) {
		errno = EBADF;
		return 0;
	}
	pick_buffering(fp, fp->_fd, NULL);
	const unsigned char *data = ptr;
	size_t total = size * nmemb;
	size_t done = 0;
	fp->_last = 2;

	while (done < total) {
		if (fp->_flags & __SNBF) {
			size_t chunk = total - done;
			if (chunk > (size_t)0x100000)
				chunk = 0x100000;
			if (write_all(fp->_fd, data + done, chunk) < 0) {
				fp->_flags |= __SERR;
				break;
			}
			fp->_base += (off_t)chunk;
			done += chunk;
			continue;
		}
		if (fp->_pos == fp->_cap && flush_write(fp) == EOF)
			break;
		size_t space = fp->_cap - fp->_pos;
		size_t chunk = total - done < space ? total - done : space;
		memcpy(fp->_buf + fp->_pos, data + done, chunk);
		fp->_pos += chunk;
		done += chunk;
		if (need_flush_line(fp, data + done - chunk, chunk) && flush_write(fp) == EOF)
			break;
	}
	return done / size;
}

size_t fread(void *ptr, size_t size, size_t nmemb, FILE *fp) {
	if (size == 0 || nmemb == 0)
		return 0;
	if (fp == NULL || !(fp->_flags & (__SRD | __SRW))) {
		errno = EBADF;
		return 0;
	}
	unsigned char *data = ptr;
	size_t total = size * nmemb;
	size_t done = 0;
	fp->_last = 1;

	/* pushback 字节先于文件内容（ungetc 的标准语义）。 */
	if (fp->_unget >= 0 && total > 0) {
		data[0] = (unsigned char)fp->_unget;
		fp->_unget = -1;
		done = 1;
	}

	while (done < total) {
		if (fp->_pos == fp->_len) {
			int got = fill_read(fp);
			if (got <= 0)
				break;
		}
		size_t avail = fp->_len - fp->_pos;
		size_t want = total - done;
		size_t chunk = avail < want ? avail : want;
		memcpy(data + done, fp->_buf + fp->_pos, chunk);
		fp->_pos += chunk;
		done += chunk;
	}
	return done / size;
}

int fgetc(FILE *fp) {
	if (fp == NULL || !(fp->_flags & (__SRD | __SRW))) {
		errno = EBADF;
		return EOF;
	}
	fp->_last = 1;
	/* 缓冲区起点处的 pushback：ungetc 在没有可回退字节时存到 _unget，
	 * 这里必须先把它交出去（否则 pushback 丢失、流位置错位）。 */
	if (fp->_unget >= 0) {
		int c = fp->_unget;
		fp->_unget = -1;
		return c;
	}
	if (fp->_pos == fp->_len) {
		int got = fill_read(fp);
		if (got <= 0)
			return EOF;
	}
	return fp->_buf[fp->_pos++];
}

int getc(FILE *fp) {
	return fgetc(fp);
}

int getchar(void) {
	return fgetc(stdin);
}

int fputc(int c, FILE *fp) {
	unsigned char byte = (unsigned char)c;
	if (fwrite(&byte, 1, 1, fp) != 1)
		return EOF;
	return byte;
}

int putc(int c, FILE *fp) {
	return fputc(c, fp);
}

int putchar(int c) {
	return fputc(c, stdout);
}

int ungetc(int c, FILE *fp) {
	if (c == EOF || fp == NULL)
		return EOF;
	if (fp->_pos > 0) {
		fp->_buf[--fp->_pos] = (unsigned char)c;
	} else if (fp->_unget < 0) {
		fp->_unget = (unsigned char)c;
	} else {
		return EOF;
	}
	fp->_flags &= ~__SEOF;
	fp->_last = 1;
	return (unsigned char)c;
}

char *fgets(char *buf, int size, FILE *fp) {
	if (buf == NULL || size <= 0) {
		errno = EINVAL;
		return NULL;
	}
	int i = 0;
	while (i < size - 1) {
		int c = fgetc(fp);
		if (c == EOF) {
			if (i == 0)
				return NULL;
			break;
		}
		buf[i++] = (char)c;
		if (c == '\n')
			break;
	}
	buf[i] = '\0';
	return buf;
}

int fputs(const char *s, FILE *fp) {
	size_t len = strlen(s);
	if (len == 0)
		return 0;
	return fwrite(s, 1, len, fp) == len ? 0 : EOF;
}

int puts(const char *s) {
	if (fputs(s, stdout) == EOF)
		return EOF;
	return fputc('\n', stdout) == EOF ? EOF : 0;
}

int feof(FILE *fp) {
	return fp != NULL && (fp->_flags & __SEOF) != 0;
}

int ferror(FILE *fp) {
	return fp != NULL && (fp->_flags & __SERR) != 0;
}

void clearerr(FILE *fp) {
	if (fp != NULL)
		fp->_flags &= ~(__SEOF | __SERR);
}

int fileno(FILE *fp) {
	return fp == NULL ? -1 : fp->_fd;
}

long ftell(FILE *fp) {
	if (fp == NULL) {
		errno = EBADF;
		return -1;
	}
	if (fp->_last == 2)
		(void)flush_write(fp);
	off_t logical = fp->_base + (off_t)fp->_pos;
	if (fp->_unget >= 0)
		logical -= 1;
	return (long)logical;
}

off_t ftello(FILE *fp) {
	return (off_t)ftell(fp);
}

int fseek(FILE *fp, long offset, int whence) {
	return fseeko(fp, (off_t)offset, whence);
}

int fseeko(FILE *fp, off_t offset, int whence) {
	if (fp == NULL || fp->_fd < 0) {
		errno = EBADF;
		return -1;
	}
	if (fp->_last == 2 && flush_write(fp) == EOF)
		return -1;
	off_t target;
	switch (whence) {
	case SEEK_SET:
		target = offset;
		break;
	case SEEK_CUR:
		target = fp->_base + (off_t)fp->_pos + offset;
		if (fp->_unget >= 0)
			target -= 1;
		break;
	case SEEK_END:
		target = lseek(fp->_fd, offset, SEEK_END);
		if (target < 0)
			return -1;
		break;
	default:
		errno = EINVAL;
		return -1;
	}
	off_t result = lseek(fp->_fd, target, SEEK_SET);
	if (result < 0)
		return -1;
	fp->_base = result;
	fp->_len = 0;
	fp->_pos = 0;
	fp->_unget = -1;
	fp->_flags &= ~__SEOF;
	fp->_last = 0;
	return 0;
}

void rewind(FILE *fp) {
	if (fseeko(fp, 0, SEEK_SET) == 0)
		clearerr(fp);
}

int setvbuf(FILE *fp, char *buf, int mode, size_t size) {
	if (fp == NULL || mode < _IOFBF || mode > _IONBF) {
		errno = EINVAL;
		return -1;
	}
	if (fp->_pos != 0) {
		/* 已经写过数据：C 标准要求 setvbuf 在任何 I/O 之前。 */
		errno = EBUSY;
		return -1;
	}
	if (fp->_owns) {
		free(fp->_buf);
		fp->_owns = 0;
	}
	fp->_flags &= ~(__SLBF | __SNBF);
	if (mode == _IONBF) {
		fp->_buf = buf != NULL ? (unsigned char *)buf : stderr_buf;
		fp->_cap = buf != NULL ? size : 1;
		fp->_flags |= __SNBF;
		return 0;
	}
	if (mode == _IOLBF)
		fp->_flags |= __SLBF;
	if (buf == NULL) {
		if (size < 1)
			size = BUFSIZ;
		buf = malloc(size);
		if (buf == NULL) {
			errno = ENOMEM;
			return -1;
		}
		fp->_owns = 1;
	}
	fp->_buf = (unsigned char *)buf;
	fp->_cap = size;
	return 0;
}

void setbuf(FILE *fp, char *buf) {
	if (buf == NULL)
		(void)setvbuf(fp, NULL, _IONBF, 0);
	else
		(void)setvbuf(fp, buf, _IOFBF, BUFSIZ);
}

static int parse_mode(const char *mode, int *flags, int *append) {
	int plus = 0;
	int rw = 0;
	for (const char *p = mode; *p; p++) {
		switch (*p) {
		case 'r':
			rw = O_RDONLY;
			break;
		case 'w':
			rw = O_WRONLY;
			break;
		case 'a':
			rw = O_WRONLY;
			*append = 1;
			break;
		case '+':
			plus = 1;
			break;
		case 'b':
		case 'e':
		case 'x':
			break;
		default:
			return -1;
		}
	}
	if (rw == 0 && mode[0] != 'r')
		return -1;
	int f = plus ? O_RDWR : rw;
	if (mode[0] == 'w')
		f |= O_CREAT | O_TRUNC;
	else if (mode[0] == 'a')
		f |= O_CREAT;
	*flags = f;
	return 0;
}

static FILE *alloc_stream(int fd, const char *mode) {
	FILE *fp = calloc(1, sizeof(FILE));
	if (fp == NULL) {
		errno = ENOMEM;
		return NULL;
	}
	fp->_cap = BUFSIZ;
	fp->_buf = malloc(fp->_cap);
	if (fp->_buf == NULL) {
		free(fp);
		errno = ENOMEM;
		return NULL;
	}
	fp->_owns = 1;
	fp->_unget = -1;
	fp->_fd = fd;
	fp->_base = 0;
	fp->_len = 0;
	fp->_pos = 0;
	fp->_last = 0;
	int plus = strchr(mode, '+') != NULL;
	if (plus)
		fp->_flags = __SRW;
	else if (mode[0] == 'r')
		fp->_flags = __SRD;
	else
		fp->_flags = __SWR;
	if (mode[0] == 'a') {
		fp->_flags |= __SAPP;
		off_t end = lseek(fd, 0, SEEK_END);
		fp->_base = end >= 0 ? end : 0;
	}
	pick_buffering(fp, fd, mode);
	return fp;
}

FILE *fopen(const char *path, const char *mode) {
	if (path == NULL || mode == NULL) {
		errno = EINVAL;
		return NULL;
	}
	int flags = 0;
	int append = 0;
	if (parse_mode(mode, &flags, &append) != 0) {
		errno = EINVAL;
		return NULL;
	}
	int fd = open(path, flags, 0666);
	if (fd < 0)
		return NULL;
	FILE *fp = alloc_stream(fd, mode);
	if (fp == NULL) {
		(void)close(fd);
		return NULL;
	}
	register_stream(fp);
	return fp;
}

FILE *fdopen(int fd, const char *mode) {
	if (fd < 0 || mode == NULL) {
		errno = EBADF;
		return NULL;
	}
	FILE *fp = alloc_stream(fd, mode);
	if (fp == NULL)
		return NULL;
	register_stream(fp);
	return fp;
}

FILE *freopen(const char *path, const char *mode, FILE *fp) {
	if (fp == NULL || mode == NULL) {
		errno = EINVAL;
		return NULL;
	}
	(void)fflush(fp);
	int fd = fp->_fd;
	if (path != NULL) {
		int flags = 0;
		int append = 0;
		if (parse_mode(mode, &flags, &append) != 0) {
			errno = EINVAL;
			return NULL;
		}
		int newfd = open(path, flags, 0666);
		if (newfd < 0)
			return NULL;
		if (fd >= 0)
			(void)close(fd);
		fd = newfd;
	} else if (fp->_fd < 0) {
		errno = EBADF;
		return NULL;
	}
	fp->_fd = fd;
	fp->_flags &= ~(__SRD | __SWR | __SRW | __SEOF | __SERR | __SAPP);
	fp->_len = fp->_pos = 0;
	fp->_unget = -1;
	fp->_last = 0;
	fp->_base = 0;
	int plus = strchr(mode, '+') != NULL;
	if (plus)
		fp->_flags |= __SRW;
	else if (mode[0] == 'r')
		fp->_flags |= __SRD;
	else
		fp->_flags |= __SWR;
	if (mode[0] == 'a') {
		fp->_flags |= __SAPP;
		off_t end = lseek(fd, 0, SEEK_END);
		if (end >= 0)
			fp->_base = end;
	}
	register_stream(fp);
	return fp;
}

int fclose(FILE *fp) {
	if (fp == NULL) {
		errno = EBADF;
		return EOF;
	}
	int result = 0;
	if (flush_write(fp) == EOF)
		result = EOF;
	if (fp->_owns) {
		free(fp->_buf);
		fp->_owns = 0;
		fp->_buf = NULL;
	}
	if (fp->_fd >= 0 && close(fp->_fd) < 0 && result == 0)
		result = EOF;
	fp->_fd = -1;
	unregister_stream(fp);
	if (fp != &stdin_file && fp != &stdout_file && fp != &stderr_file)
		free(fp);
	return result;
}

void perror(const char *s) {
	int saved = errno;
	if (s != NULL && *s != '\0') {
		(void)fputs(s, stderr);
		(void)fputs(": ", stderr);
	}
	(void)fputs(strerror(saved), stderr);
	(void)fputc('\n', stderr);
}

int remove(const char *path) {
	if (path == NULL) {
		errno = EINVAL;
		return -1;
	}
	if (unlink(path) == 0)
		return 0;
	int saved = errno;
	if (saved == EISDIR || saved == EPERM) {
		if (rmdir(path) == 0)
			return 0;
	}
	errno = saved;
	return -1;
}

/* ---------------- fgetpos/fsetpos、tmpfile/tmpnam、getw/putw ---------------- */

int fgetpos(FILE *fp, fpos_t *pos) {
	if (fp == NULL || pos == NULL) {
		errno = EINVAL;
		return -1;
	}
	off_t o = ftello(fp);
	if (o < 0)
		return -1;
	*pos = (fpos_t)o;
	return 0;
}

int fsetpos(FILE *fp, const fpos_t *pos) {
	if (fp == NULL || pos == NULL) {
		errno = EINVAL;
		return -1;
	}
	return fseeko(fp, (off_t)*pos, SEEK_SET);
}

int getw(FILE *fp) {
	int w;
	if (fread(&w, sizeof(w), 1, fp) != 1)
		return EOF;
	return w;
}

int putw(int w, FILE *fp) {
	return fwrite(&w, sizeof(w), 1, fp) == 1 ? 0 : EOF;
}

FILE *tmpfile(void) {
	static unsigned counter;
	char name[64];
	for (int attempt = 0; attempt < 100; attempt++) {
		int n = snprintf(name, sizeof(name), "/tmp/forma_tmp_%d_%u",
		    (int)getpid(), counter++);
		if (n <= 0 || n >= (int)sizeof(name))
			break;
		int fd = open(name, O_RDWR | O_CREAT | O_EXCL, 0600);
		if (fd < 0) {
			if (errno == EEXIST)
				continue;
			return NULL;
		}
		/* 立即 unlink：句柄仍有效，退出时不会留下垃圾文件。 */
		(void)unlink(name);
		FILE *fp = alloc_stream(fd, "w+");
		if (fp == NULL) {
			(void)close(fd);
			return NULL;
		}
		register_stream(fp);
		return fp;
	}
	errno = EEXIST;
	return NULL;
}

char *tmpnam(char *buf) {
	static char internal[L_tmpnam];
	static unsigned counter;
	char *out = buf != NULL ? buf : internal;
	(void)snprintf(out, L_tmpnam, "/tmp/forma_tmpname_%d_%u", (int)getpid(),
	    counter++);
	return out;
}
