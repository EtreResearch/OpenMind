// Temporary: an app that starts the program in its llm folder, like OpenMind does, and notes what happens.
#include <errno.h>
#include <libgen.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
#ifdef __APPLE__
#include <mach-o/dyld.h>
#else
static int _NSGetExecutablePath(char *p, uint32_t *n) { ssize_t r = readlink("/proc/self/exe", p, *n - 1); p[r] = 0; return 0; }
#endif
extern char **environ;

static void run(FILE *f, const char *what, int limit, char *const argv[]) {
  posix_spawn_file_actions_t to_file;
  posix_spawn_file_actions_init(&to_file);
  posix_spawn_file_actions_adddup2(&to_file, fileno(f), 1);
  posix_spawn_file_actions_adddup2(&to_file, fileno(f), 2);
  fprintf(f, "== %s\n", what);
  pid_t pid;
  int error = posix_spawn(&pid, argv[0], &to_file, NULL, argv, environ);
  if (error) { fprintf(f, "RESULT %s: cannot start: %s\n", what, strerror(error)); return; }
  for (int i = 0; i < limit * 10; i++) {
    int status;
    if (waitpid(pid, &status, WNOHANG) == pid) {
      if (WIFEXITED(status)) fprintf(f, "RESULT %s: exit %d after %.1f s\n", what, WEXITSTATUS(status), i / 10.0);
      else fprintf(f, "RESULT %s: killed by signal %d after %.1f s\n", what, WTERMSIG(status), i / 10.0);
      return;
    }
    usleep(100000);
  }
  fprintf(f, "RESULT %s: still held up after %d s\n", what, limit);
  kill(pid, SIGKILL);
}

int main(void) {
  char exe[4096], buffer[4096], name[256], out[512], inside[4200], loose[4200];
  uint32_t size = sizeof exe;
  _NSGetExecutablePath(exe, &size);
  strcpy(buffer, exe);
  char *contents = dirname(dirname(buffer));  // .../Name.app/Contents
  snprintf(inside, sizeof inside, "%s/Resources/llm/llama-server", contents);
  char *app = basename(dirname(contents));
  snprintf(name, sizeof name, "%.*s", (int)strcspn(app, "."), app);
  snprintf(out, sizeof out, "/tmp/gk/%s.txt", name);
  snprintf(loose, sizeof loose, "/tmp/gk/loose-%s/llama-server", name);
  FILE *f = fopen(out, "a");
  if (!f) return 1;
  setvbuf(f, NULL, _IONBF, 0);
  fprintf(f, "RESULT app: started from %s\n", exe);
  // The question: may the app start the engine inside its own bundle?
  run(f, "engine inside the app", 20, (char *[]){"/usr/bin/nice", "-n", "10", inside, "--version", NULL});
  // The control: the same engine, downloaded, but not part of an app. macOS has to stop this one.
  run(f, "engine outside the app", 12, (char *[]){"/usr/bin/nice", "-n", "10", loose, "--version", NULL});
  // How long the graphics chip takes to get ready the first time, and the second time.
  run(f, "first use of the graphics chip", 60, (char *[]){"/usr/bin/nice", "-n", "10", inside, "--list-devices", NULL});
  run(f, "second use of the graphics chip", 60, (char *[]){"/usr/bin/nice", "-n", "10", inside, "--list-devices", NULL});
  fprintf(f, "RESULT done\n");
  return 0;
}
