/*
 * A filesystem that joins several folders ("disks") as Unraid's user shares do, and lacks what they
 * lack, for the tests and share-probe to run on. scripts/share-fs/run.sh builds and mounts it.
 *
 *   share-fs <mount point> <disk>... [-- <option>...]
 *
 * As a user share: a path is looked up on each disk in turn and the first that has it answers; a new
 * file goes to the next disk in turn, so that the files of one folder are on several; a rename or a
 * link stays on the disk of its source, whatever the target's folder is on; a folder is the sum of
 * the folders of its name; renameat2 with a flag is EINVAL; an inode number has the disk in its high
 * bits.
 *
 * Options, each something a filesystem may do worse:
 *   nolink      no hard links (ENOTSUP), as with "support Hard Links" off
 *   nodirsync   fsync of a folder is EINVAL
 *   newino      each look gives a file another inode number
 *   oneino      all files have one inode number
 *   shadow      a rename leaves a file that another disk has at the target, which may then hide it
 *   nocase      names that differ in ASCII case are one
 *   full=N      a disk takes N bytes more in all, then no byte and no new file: ENOSPC, and the free
 *               space told is not less, as below the "Minimum free space" of a share. SIGUSR1 makes
 *               room again, and SIGUSR2 takes all there is
 *   quota       with full=N, new files are made as ever and only their bytes refused, and the free
 *               space told is 1 GiB, or 2 GiB once there is room again: as under a quota
 *   renames     renameat2 with RENAME_NOREPLACE works
 */
#define FUSE_USE_VERSION 31
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <fuse.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/xattr.h>
#include <unistd.h>

#define MAX_DISKS 8
static const char *disks[MAX_DISKS];
static int disk_count;
static bool nolink, nodirsync, newino, oneino, shadow, nocase, renames, quota;
static long long room = -1;
static bool spent;
static unsigned next_disk;
static uint64_t next_ino = 1000;
static pthread_mutex_t guard = PTHREAD_MUTEX_INITIALIZER;

/* The path of `path` on the disk `disk`, with the case its names have there under `nocase`. */
static void at(char *out, int disk, const char *path)
{
	size_t used = snprintf(out, PATH_MAX, "%s", disks[disk]);
	if (!nocase) {
		snprintf(out + used, PATH_MAX - used, "%s", path);
		return;
	}
	while (*path) {
		while (*path == '/')
			path++;
		size_t length = strcspn(path, "/");
		if (!length)
			break;
		char name[NAME_MAX + 1];
		snprintf(name, sizeof name, "%.*s", (int)length, path);
		DIR *dir = opendir(out);
		if (dir) {
			struct dirent *entry;
			while ((entry = readdir(dir)))
				if (!strcasecmp(entry->d_name, name)) {
					strcpy(name, entry->d_name);
					break;
				}
			closedir(dir);
		}
		used += snprintf(out + used, PATH_MAX - used, "/%s", name);
		path += length;
	}
}

/* The first disk that has `path`, from `from` on, or -1. */
static int found(const char *path, int from, char *out)
{
	struct stat st;
	for (int disk = from; disk < disk_count; disk++) {
		at(out, disk, path);
		if (!lstat(out, &st))
			return disk;
	}
	return -1;
}

/* Makes the folder that holds `path` on `disk`, as it is on the disk that has it. */
static int make_parent(int disk, const char *path)
{
	char parent[PATH_MAX], here[PATH_MAX], there[PATH_MAX];
	snprintf(parent, sizeof parent, "%s", path);
	char *slash = strrchr(parent, '/');
	if (!slash || slash == parent)
		return 0;
	*slash = 0;
	struct stat st;
	at(here, disk, parent);
	if (!lstat(here, &st))
		return 0;
	if (found(parent, 0, there) < 0)
		return -ENOENT;
	if (lstat(there, &st))
		return -errno;
	int made = make_parent(disk, parent);
	if (made)
		return made;
	at(here, disk, parent);
	if (mkdir(here, st.st_mode & 07777) && errno != EEXIST)
		return -errno;
	chmod(here, st.st_mode & 07777);
	return geteuid() == 0 && lchown(here, st.st_uid, st.st_gid) ? -errno : 0;
}

static int turn(void)
{
	return __atomic_fetch_add(&next_disk, 1, __ATOMIC_RELAXED) % disk_count;
}

static void tag(struct stat *st, int disk)
{
	if (oneino)
		st->st_ino = 7;
	else if (newino)
		st->st_ino = __atomic_fetch_add(&next_ino, 1, __ATOMIC_RELAXED);
	else
		st->st_ino |= (uint64_t)(disk + 1) << 48;
}

static int do_getattr(const char *path, struct stat *st, struct fuse_file_info *fi)
{
	char real[PATH_MAX];
	int disk = found(path, 0, real);
	if (fi && fi->fh) {
		if (fstat(fi->fh, st))
			return -errno;
		tag(st, disk < 0 ? 0 : disk);
		return 0;
	}
	if (disk < 0)
		return -ENOENT;
	if (lstat(real, st))
		return -errno;
	tag(st, disk);
	return 0;
}

static int do_readdir(const char *path, void *buffer, fuse_fill_dir_t fill, off_t offset,
		      struct fuse_file_info *fi, enum fuse_readdir_flags flags)
{
	(void)offset, (void)fi, (void)flags;
	bool any = false;
	for (int disk = 0; disk < disk_count; disk++) {
		char real[PATH_MAX], entry_path[PATH_MAX], first[PATH_MAX];
		at(real, disk, path);
		DIR *dir = opendir(real);
		if (!dir)
			continue;
		any = true;
		struct dirent *entry;
		while ((entry = readdir(dir))) {
			snprintf(entry_path, sizeof entry_path, "%s/%s", path, entry->d_name);
			bool dots = !strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..");
			if (dots ? disk > 0 : found(entry_path, 0, first) != disk)
				continue;
			struct stat st = {.st_ino = entry->d_ino, .st_mode = DTTOIF(entry->d_type)};
			tag(&st, disk);
			fill(buffer, entry->d_name, &st, 0, 0);
		}
		closedir(dir);
	}
	return any ? 0 : -ENOENT;
}

static int own(const char *real)
{
	struct fuse_context *who = fuse_get_context();
	return geteuid() == 0 && lchown(real, who->uid, who->gid) ? -errno : 0;
}

static int do_create(const char *path, mode_t mode, struct fuse_file_info *fi)
{
	char real[PATH_MAX];
	int disk = found(path, 0, real);
	if (disk < 0) {
		if (spent && !quota)
			return -ENOSPC;
		disk = turn();
		int made = make_parent(disk, path);
		if (made)
			return made;
		at(real, disk, path);
	}
	int fd = open(real, fi->flags & ~O_NOFOLLOW, mode);
	if (fd < 0)
		return -errno;
	fi->fh = fd;
	return own(real);
}

static int do_open(const char *path, struct fuse_file_info *fi)
{
	char real[PATH_MAX];
	if (found(path, 0, real) < 0)
		return -ENOENT;
	int fd = open(real, fi->flags & ~O_NOFOLLOW);
	if (fd < 0)
		return -errno;
	fi->fh = fd;
	return 0;
}

static int do_read(const char *path, char *data, size_t size, off_t offset, struct fuse_file_info *fi)
{
	(void)path;
	ssize_t got = pread(fi->fh, data, size, offset);
	return got < 0 ? -errno : got;
}

static int do_write(const char *path, const char *data, size_t size, off_t offset,
		    struct fuse_file_info *fi)
{
	(void)path;
	if (room >= 0) {
		pthread_mutex_lock(&guard);
		bool fits = room >= (long long)size;
		if (fits)
			room -= size;
		else
			spent = true;
		pthread_mutex_unlock(&guard);
		if (!fits)
			return -ENOSPC;
	}
	ssize_t put = pwrite(fi->fh, data, size, offset);
	return put < 0 ? -errno : put;
}

static int do_release(const char *path, struct fuse_file_info *fi)
{
	(void)path;
	close(fi->fh);
	return 0;
}

static int do_fsync(const char *path, int data, struct fuse_file_info *fi)
{
	(void)path;
	return (data ? fdatasync(fi->fh) : fsync(fi->fh)) ? -errno : 0;
}

static int do_fsyncdir(const char *path, int data, struct fuse_file_info *fi)
{
	(void)path, (void)data, (void)fi;
	return nodirsync ? -EINVAL : 0;
}

static int do_truncate(const char *path, off_t size, struct fuse_file_info *fi)
{
	char real[PATH_MAX];
	if (fi && fi->fh)
		return ftruncate(fi->fh, size) ? -errno : 0;
	if (found(path, 0, real) < 0)
		return -ENOENT;
	return truncate(real, size) ? -errno : 0;
}

static int do_mkdir(const char *path, mode_t mode)
{
	char real[PATH_MAX];
	if (found(path, 0, real) >= 0)
		return -EEXIST;
	if (spent && !quota)
		return -ENOSPC;
	int disk = turn();
	int made = make_parent(disk, path);
	if (made)
		return made;
	at(real, disk, path);
	return mkdir(real, mode) ? -errno : own(real);
}

static int do_mknod(const char *path, mode_t mode, dev_t device)
{
	char real[PATH_MAX];
	int disk = turn();
	int made = make_parent(disk, path);
	if (made)
		return made;
	at(real, disk, path);
	return mknod(real, mode, device) ? -errno : own(real);
}

static int do_unlink(const char *path)
{
	char real[PATH_MAX];
	if (found(path, 0, real) < 0)
		return -ENOENT;
	return unlink(real) ? -errno : 0;
}

static int do_rmdir(const char *path)
{
	char real[PATH_MAX];
	int disk = found(path, 0, real);
	if (disk < 0)
		return -ENOENT;
	for (int each = disk; each >= 0; each = found(path, each + 1, real)) {
		DIR *dir = opendir(real);
		if (!dir)
			return -errno;
		struct dirent *entry;
		int entries = 0;
		while ((entry = readdir(dir)))
			entries++;
		closedir(dir);
		if (entries > 2)
			return -ENOTEMPTY;
	}
	for (int each = found(path, 0, real); each >= 0; each = found(path, each + 1, real))
		if (rmdir(real))
			return -errno;
	return 0;
}

static int do_symlink(const char *to, const char *path)
{
	char real[PATH_MAX];
	int disk = turn();
	int made = make_parent(disk, path);
	if (made)
		return made;
	at(real, disk, path);
	return symlink(to, real) ? -errno : own(real);
}

static int do_readlink(const char *path, char *out, size_t size)
{
	char real[PATH_MAX];
	if (found(path, 0, real) < 0)
		return -ENOENT;
	ssize_t length = readlink(real, out, size - 1);
	if (length < 0)
		return -errno;
	out[length] = 0;
	return 0;
}

static int do_rename(const char *from, const char *to, unsigned flags)
{
	char real[PATH_MAX], target[PATH_MAX], other[PATH_MAX];
	struct stat st;
	if (flags && !(renames && flags == RENAME_NOREPLACE))
		return -EINVAL;
	int disk = found(from, 0, real);
	if (disk < 0)
		return -ENOENT;
	if (lstat(real, &st))
		return -errno;
	if (flags && found(to, 0, other) >= 0)
		return -EEXIST;
	do {
		int made = make_parent(disk, to);
		if (made)
			return made;
		at(target, disk, to);
		if (rename(real, target))
			return -errno;
		/* A folder is on every disk that has files of it. */
	} while (S_ISDIR(st.st_mode) && (disk = found(from, disk + 1, real)) >= 0);
	if (!S_ISDIR(st.st_mode) && !shadow)
		for (int each = 0; each < disk_count; each++)
			if (each != disk) {
				at(other, each, to);
				unlink(other);
			}
	return 0;
}

static int do_link(const char *from, const char *to)
{
	char real[PATH_MAX], target[PATH_MAX];
	if (nolink)
		return -ENOTSUP;
	int disk = found(from, 0, real);
	if (disk < 0)
		return -ENOENT;
	if (found(to, 0, target) >= 0)
		return -EEXIST;
	int made = make_parent(disk, to);
	if (made)
		return made;
	at(target, disk, to);
	return link(real, target) ? -errno : 0;
}

static int do_chmod(const char *path, mode_t mode, struct fuse_file_info *fi)
{
	(void)fi;
	char real[PATH_MAX];
	int disk = found(path, 0, real);
	if (disk < 0)
		return -ENOENT;
	for (; disk >= 0; disk = found(path, disk + 1, real))
		if (chmod(real, mode))
			return -errno;
	return 0;
}

static int do_chown(const char *path, uid_t uid, gid_t gid, struct fuse_file_info *fi)
{
	(void)fi;
	char real[PATH_MAX];
	int disk = found(path, 0, real);
	if (disk < 0)
		return -ENOENT;
	for (; disk >= 0; disk = found(path, disk + 1, real))
		if (lchown(real, uid, gid))
			return -errno;
	return 0;
}

static int do_utimens(const char *path, const struct timespec times[2], struct fuse_file_info *fi)
{
	(void)fi;
	char real[PATH_MAX];
	if (found(path, 0, real) < 0)
		return -ENOENT;
	return utimensat(AT_FDCWD, real, times, AT_SYMLINK_NOFOLLOW) ? -errno : 0;
}

/* The free space is the sum of the disks'. One device holds them all here, so it counts once. */
static int do_statfs(const char *path, struct statvfs *out)
{
	(void)path;
	if (statvfs(disks[0], out))
		return -errno;
	if (quota)
		out->f_bavail = out->f_bfree = (room < 0 ? 2ULL << 30 : 1ULL << 30) / out->f_frsize;
	return 0;
}

static int do_getxattr(const char *path, const char *name, char *value, size_t size)
{
	if (strcmp(name, "system.LOCATIONS"))
		return -ENODATA;
	char real[PATH_MAX], text[64] = "";
	size_t used = 0;
	for (int disk = found(path, 0, real); disk >= 0; disk = found(path, disk + 1, real))
		used += snprintf(text + used, sizeof text - used, "%s%d", used ? "," : "", disk + 1);
	if (!size)
		return used;
	if (size < used)
		return -ERANGE;
	memcpy(value, text, used);
	return used;
}

static void make_room(int signal)
{
	(void)signal;
	room = -1;
	spent = false;
}

static void take_room(int signal)
{
	(void)signal;
	room = 0;
	spent = true;
}

static void *do_init(struct fuse_conn_info *conn, struct fuse_config *config)
{
	(void)conn;
	config->use_ino = 1;
	return NULL;
}

static const struct fuse_operations operations = {
	.init = do_init, .getattr = do_getattr, .readdir = do_readdir, .create = do_create,
	.open = do_open, .read = do_read, .write = do_write, .release = do_release,
	.fsync = do_fsync, .fsyncdir = do_fsyncdir, .truncate = do_truncate, .mkdir = do_mkdir, .mknod = do_mknod,
	.unlink = do_unlink, .rmdir = do_rmdir, .symlink = do_symlink, .readlink = do_readlink,
	.rename = do_rename, .link = do_link, .chmod = do_chmod, .chown = do_chown,
	.utimens = do_utimens, .statfs = do_statfs, .getxattr = do_getxattr,
};

int main(int argc, char **argv)
{
	int next = 2;
	for (; next < argc && strcmp(argv[next], "--"); next++)
		if (disk_count < MAX_DISKS)
			disks[disk_count++] = realpath(argv[next], NULL);
	for (next++; next < argc; next++) {
		const char *option = argv[next];
		if (!strcmp(option, "nolink")) nolink = true;
		else if (!strcmp(option, "nodirsync")) nodirsync = true;
		else if (!strcmp(option, "newino")) newino = true;
		else if (!strcmp(option, "oneino")) oneino = true;
		else if (!strcmp(option, "shadow")) shadow = true;
		else if (!strcmp(option, "nocase")) nocase = true;
		else if (!strcmp(option, "renames")) renames = true;
		else if (!strcmp(option, "quota")) quota = true;
		else if (!strncmp(option, "full=", 5)) room = atoll(option + 5);
		else {
			fprintf(stderr, "no option %s\n", option);
			return 2;
		}
	}
	if (!disk_count) {
		fprintf(stderr, "usage: share-fs <mount point> <disk>... [-- <option>...]\n");
		return 2;
	}
	umask(0);
	signal(SIGUSR1, make_room);
	signal(SIGUSR2, take_room);
	char *as_user = "fsname=share,subtype=sharefs";
	char *as_root = "fsname=share,subtype=sharefs,allow_other,default_permissions";
	char *fuse_argv[] = {argv[0], argv[1], "-f", "-o", geteuid() ? as_user : as_root, NULL};
	return fuse_main(5, fuse_argv, &operations, NULL);
}
