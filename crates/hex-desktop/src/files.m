#import <AppKit/AppKit.h>
#include <dirent.h>
#include <stdatomic.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

typedef unsigned char Buffer[4096];
typedef unsigned char Snapshot[32768];
@interface HexagonFiles : NSObject
@end

static BOOL safeName(NSString *name) {
    if (!name.length || [name lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 255) return NO;
    NSString *s = name.lowercaseString;
    if ([@[@".", @"..", @".git", @".hg", @".svn", @".hexagon", @".ssh", @".gnupg",
        @".aws", @".kube", @".docker", @".azure", @".gcloud", @".1password",
        @".env", @".npmrc", @".netrc", @".pypirc", @".yarnrc", @".yarnrc.yml",
        @".git-credentials", @".pgpass", @".my.cnf", @"credentials.json",
        @"service-account.json", @"secrets.yaml", @"secrets.yml", @"secrets.json",
        @"master.key", @"credentials.yml.enc", @"terraform.tfstate",
        @"terraform.tfstate.backup", @".ds_store", @"thumbs.db",
        @"node_modules", @"target", @"__pycache__"] containsObject:s]) return NO;
    for (NSString *prefix in @[@".env", @".hex-write-", @"id_rsa", @"id_ed25519", @"id_ecdsa", @"id_dsa"]) {
        if ([s hasPrefix:prefix]) return NO;
    }
    for (NSString *suffix in @[@".pem", @".key", @".p12", @".pfx", @".jks", @".keystore",
        @".kdbx", @".ovpn", @".ppk", @".age", @".gpg", @".asc"]) {
        if ([s hasSuffix:suffix]) return NO;
    }
    return [s rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location == NSNotFound &&
        [s rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"/\\:\u200b\u200c\u200d\u200e\u200f\u202a\u202b\u202c\u202d\u202e\u2066\u2067\u2068\u2069\ufeff"]].location == NSNotFound;
}

// fdopendir takes ownership. Open descendants relative to the held directory.
static BOOL walk(int fd, NSString *prefix, unsigned depth, NSMutableArray *entries,
                 unsigned *files, NSUInteger *remaining, unsigned *visited, BOOL *truncated) {
    DIR *dir = fdopendir(fd);
    if (!dir) { close(fd); return NO; }
    BOOL ok = YES;
    while (!*truncated) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) { ok = !errno; break; }
        if (++*visited > 4096) { *truncated = YES; break; }
        NSString *name = [NSString stringWithUTF8String:entry->d_name];
        if (!safeName(name)) continue;
        struct stat st;
        if (fstatat(fd,entry->d_name,&st,AT_SYMLINK_NOFOLLOW)) continue;
        BOOL folder = S_ISDIR(st.st_mode);
        if (!folder && (!S_ISREG(st.st_mode) || st.st_nlink != 1)) continue;
        NSString *path = prefix.length ? [prefix stringByAppendingFormat:@"/%@",name] : name;
        if ([path lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 1024) continue;
        NSDictionary *item = @{@"path":path,@"kind":folder ? @"directory" : @"file"};
        NSUInteger size = [NSJSONSerialization dataWithJSONObject:item options:NSJSONWritingWithoutEscapingSlashes error:NULL].length + !!entries.count;
        if (size > *remaining) {
            *truncated = YES;
            break;
        }
        *remaining -= size;
        [entries addObject:item];
        if (!folder) ++*files;
        if (*files == 500 || entries.count == 512 || depth == 6 || *remaining <= 1) {
            *truncated = YES;
            break;
        }
        if (!folder) continue;
        int sub = openat(fd,entry->d_name,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
        if (sub < 0 || !walk(sub,path,depth+1,entries,files,remaining,visited,truncated)) {
            ok = NO;
            break;
        }
    }
    closedir(dir);
    return ok;
}

@implementation HexagonFiles
+ (int)snapshot:(const Buffer *)root output:(Snapshot *)out {
    @autoreleasepool {
        if (strnlen((const char *)root,sizeof(Buffer)) == sizeof(Buffer)) return 0;
        int fd = open((const char *)root,O_RDONLY|O_DIRECTORY|O_NOFOLLOW_ANY|O_CLOEXEC);
        if (fd < 0) return 0;
        NSMutableArray *entries = [NSMutableArray array];
        BOOL truncated = NO;
        unsigned files = 0, visited = 0;
        // true costs one byte less than false. At either exact boundary, stop immediately.
        NSUInteger remaining = sizeof(Snapshot) - strlen("{\"entries\":[],\"folder_truncated\":true}");
        if (!walk(fd,@"",1,entries,&files,&remaining,&visited,&truncated)) return 0;
        NSData *data = [NSJSONSerialization dataWithJSONObject:@{@"entries":entries,@"folder_truncated":@(truncated)}
            options:NSJSONWritingWithoutEscapingSlashes error:NULL];
        if (data.length > sizeof(Snapshot)) return 0;
        [data getBytes:out length:data.length];
        return (int)data.length;
    }
}

+ (int)prepare:(const Buffer *)path device:(uint64_t)device inode:(uint64_t)inode directory:(int)dir application:(const Buffer *)appID fileURL:(Buffer *)fileOut appURL:(Buffer *)appOut {
    @autoreleasepool {
    BOOL edit = appID != NULL;
    if (NSThread.isMainThread || strnlen((const char *)path,sizeof(Buffer)) == sizeof(Buffer)) return 0;
    int fd = open((const char *)path,O_RDONLY|O_NOFOLLOW_ANY|O_NONBLOCK|O_CLOEXEC);
    if (fd < 0) return 0;
    struct stat st;
    char actual[PATH_MAX];
    BOOL ok = !fstat(fd,&st) && (uint64_t)st.st_dev == device && st.st_ino == inode &&
        (dir ? S_ISDIR(st.st_mode) : (S_ISREG(st.st_mode) && st.st_nlink == 1)) &&
        (!edit || dir || !(st.st_mode & 0111)) && !fcntl(fd,F_GETPATH,actual) &&
        !strcmp(actual,(const char *)path);
    if (ok) {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:actual isDirectory:dir relativeToURL:nil].fileReferenceURL;
        struct stat ref;
        const char *resolved = url.filePathURL.fileSystemRepresentation;
        ok = url.isFileReferenceURL && resolved && !strcmp(resolved,actual) &&
            !lstat(resolved,&ref) && ref.st_dev == st.st_dev && ref.st_ino == st.st_ino &&
            ref.st_mode == st.st_mode && ref.st_nlink == st.st_nlink &&
            [url.absoluteString getCString:(char *)fileOut maxLength:sizeof(Buffer) encoding:NSUTF8StringEncoding];
        if (ok && edit) {
            NSString *identifier = [[NSString alloc] initWithBytes:appID
                length:strnlen((const char *)appID,sizeof(Buffer)) encoding:NSUTF8StringEncoding];
            NSDictionary *allowed = dir
                ? @{@"com.todesktop.230313mzl4w4u92":@"/Applications/Cursor.app",
                    @"dev.zed.Zed":@"/Applications/Zed.app",
                    @"com.microsoft.VSCode":@"/Applications/Visual Studio Code.app",
                    @"com.mitchellh.ghostty":@"/Applications/Ghostty.app",
                    @"com.googlecode.iterm2":@"/Applications/iTerm.app",
                    @"com.apple.Terminal":@"/System/Applications/Utilities/Terminal.app"}
                : @{@"com.apple.TextEdit":@"/System/Applications/TextEdit.app",
                    @"com.todesktop.230313mzl4w4u92":@"/Applications/Cursor.app",
                    @"dev.zed.Zed":@"/Applications/Zed.app",
                    @"com.microsoft.VSCode":@"/Applications/Visual Studio Code.app"};
            NSString *name = allowed[identifier];
            NSURL *app = name ? [NSURL fileURLWithPath:name isDirectory:YES] : nil;
            NSURL *reference = app.fileReferenceURL;
            ok = reference.isFileReferenceURL && [reference.filePathURL.URLByResolvingSymlinksInPath.path isEqual:name] &&
                [[NSBundle bundleWithURL:reference].bundleIdentifier isEqual:identifier] &&
                [reference.absoluteString getCString:(char *)appOut maxLength:sizeof(Buffer) encoding:NSUTF8StringEncoding];
        }
    }
    close(fd);
    return ok;
    }
}

static NSURL *referenceURL(const Buffer *buffer) {
    NSString *text = [[NSString alloc] initWithBytes:buffer length:strnlen((const char *)buffer,sizeof(Buffer))
        encoding:NSUTF8StringEncoding];
    NSURL *url = text ? [NSURL URLWithString:text] : nil;
    return url.isFileReferenceURL ? url : nil;
}
static BOOL openEditor(NSWorkspace *workspace, NSURL *file, NSURL *app) API_AVAILABLE(macos(10.15)) {
    static atomic_bool opening;
    if (!workspace || !file || !app || atomic_exchange(&opening, true)) return NO;
    @try {
        [workspace openURLs:@[file] withApplicationAtURL:app
            configuration:NSWorkspaceOpenConfiguration.configuration
            completionHandler:^(NSRunningApplication *application, NSError *error) {
                atomic_store(&opening, false);
            }];
        return YES;
    } @catch (NSException *exception) {
        // No proof of non-submission. Only the completion can release this request.
        return NO;
    }
}

+ (int)show:(const Buffer *)file application:(const Buffer *)application {
    if (!NSThread.isMainThread) return 0;
    NSURL *url = referenceURL(file);
    if (!url) return 0;
    if (!application) [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[url]];
    else if (@available(macOS 10.15,*)) {
        NSURL *app = referenceURL(application);
        return openEditor(NSWorkspace.sharedWorkspace, url, app);
    } else return 0;
    return 1;
}

// INV-V38-TREE-01: Verify target (dev, ino), parent (pDev, pIno), F_GETPATH, and entry kind
// via lstat / AT_SYMLINK_NOFOLLOW immediately before NSFileManager.trashItemAtURL.
// NEVER follow symlinks: trashing a symlink moves only the link itself, leaving its target intact.
+ (int)trash:(const Buffer *)path device:(uint64_t)dev inode:(uint64_t)ino parentDevice:(uint64_t)pDev parentInode:(uint64_t)pIno directory:(int)dir symlink:(int)sym {
    @autoreleasepool {
        if (!path || (dir && sym)) return 0;
        const char *raw = (const char *)path;
        size_t len = strnlen(raw, sizeof(Buffer));
        if (!len || len == sizeof(Buffer) || len >= PATH_MAX || raw[0] != '/') return 0;
        const char *slash = strrchr(raw, '/');
        if (!slash || slash == raw) return 0;
        const char *name = slash + 1;
        if (!name[0] || !strcmp(name, ".") || !strcmp(name, "..")) return 0;
        size_t parentLen = (size_t)(slash - raw);
        if (parentLen >= PATH_MAX) return 0;
        char parentPath[PATH_MAX];
        memcpy(parentPath, raw, parentLen);
        parentPath[parentLen] = '\0';

        int parentFd = open(parentPath, O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY | O_CLOEXEC);
        if (parentFd < 0) return 0;
        struct stat pSt;
        char actualParent[PATH_MAX];
        BOOL parentOk = !fstat(parentFd, &pSt)
            && S_ISDIR(pSt.st_mode)
            && (uint64_t)pSt.st_dev == pDev
            && pSt.st_ino == pIno
            && !fcntl(parentFd, F_GETPATH, actualParent)
            && !strcmp(actualParent, parentPath);
        if (!parentOk) {
            close(parentFd);
            return 0;
        }

        struct stat st, atSt;
        BOOL entryOk = !lstat(raw, &st)
            && !fstatat(parentFd, name, &atSt, AT_SYMLINK_NOFOLLOW)
            && (uint64_t)st.st_dev == dev
            && st.st_ino == ino
            && atSt.st_dev == st.st_dev
            && atSt.st_ino == st.st_ino
            && atSt.st_mode == st.st_mode
            && (sym
                ? S_ISLNK(st.st_mode)
                : (dir ? S_ISDIR(st.st_mode) : (S_ISREG(st.st_mode) && st.st_nlink == 1)));
        if (!entryOk) {
            close(parentFd);
            return 0;
        }

        int entryFlags = sym
            ? (O_RDONLY | O_SYMLINK | O_CLOEXEC)
            : (dir ? (O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
                   : (O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC));
        int entryFd = openat(parentFd, name, entryFlags);
        close(parentFd);
        if (entryFd < 0) return 0;
        struct stat fdSt;
        char actualEntry[PATH_MAX];
        BOOL pathOk = !fstat(entryFd, &fdSt)
            && (uint64_t)fdSt.st_dev == dev
            && fdSt.st_ino == ino
            && fdSt.st_mode == st.st_mode
            && !fcntl(entryFd, F_GETPATH, actualEntry)
            && !strcmp(actualEntry, raw);
        close(entryFd);
        if (!pathOk) return 0;

        // Re-verify via lstat immediately prior to trashItemAtURL.
        struct stat finalSt;
        if (lstat(actualEntry, &finalSt)
            || (uint64_t)finalSt.st_dev != dev
            || finalSt.st_ino != ino
            || finalSt.st_mode != st.st_mode) {
            return 0;
        }

        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:actualEntry
                                                    isDirectory:(dir && !sym)
                                                  relativeToURL:nil];
        if (!url) return 0;
        NSFileManager *fm = [[NSFileManager alloc] init];
        NSError *error = nil;
        return [fm trashItemAtURL:url resultingItemURL:nil error:&error] ? 1 : 0;
    }
}
@end
