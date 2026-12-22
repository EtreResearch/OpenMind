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

static void run(FILE *f, const char *what, char *const argv[]) {
  posix_spawn_file_actions_t to_file;
  posix_spawn_file_actions_init(&to_file);
  posix_spawn_file_actions_adddup2(&to_file, fileno(f), 1);
  posix_spawn_file_actions_adddup2(&to_file, fileno(f), 2);
  fprintf(f, "== %s\n", what);
  pid_t pid;
  int error = posix_spawn(&pid, argv[0], &to_file, NULL, argv, environ);
  if (error) { fprintf(f, "RESULT %s: cannot start: %s\n", what, strerror(error)); return; }
  for (int i = 0; i < 150; i++) {
    int status;
    if (waitpid(pid, &status, WNOHANG) == pid) {
      if (WIFEXITED(status)) fprintf(f, "RESULT %s: exit %d after %.1f s\n", what, WEXITSTATUS(status), i / 10.0);
      else fprintf(f, "RESULT %s: killed by signal %d after %.1f s\n", what, WTERMSIG(status), i / 10.0);
      return;
    }
    usleep(100000);
  }
  fprintf(f, "RESULT %s: still held up after 15 s\n", what);
  kill(pid, SIGKILL);
}

int main(void) {
  char exe[4096], buffer[4096], name[256], out[512], llm[4096], engine[4200], copy[5000], copied[600];
  uint32_t size = sizeof exe;
  _NSGetExecutablePath(exe, &size);
  strcpy(buffer, exe);
  char *contents = dirname(dirname(buffer));  // …/Name.app/Contents
  snprintf(llm, sizeof llm, "%s/Resources/llm", contents);
  char *app = basename(dirname(contents));
  snprintf(name, sizeof name, "%.*s", (int)strcspn(app, "."), app);
  snprintf(out, sizeof out, "/tmp/gk/%s.txt", name);
  FILE *f = fopen(out, "a");
  if (!f) return 1;
  setvbuf(f, NULL, _IONBF, 0);
  fprintf(f, "RESULT app: started from %s\n", exe);

  snprintf(engine, sizeof engine, "%s/llama-server", llm);
  run(f, "engine", (char *[]){"/usr/bin/nice", "-n", "10", engine, "--list-devices", NULL});
  // Two ways out if that is blocked: run a copy that OpenMind writes itself, or clear the attribute.
  snprintf(copied, sizeof copied, "/tmp/gk/copy-%s", name);
  snprintf(copy, sizeof copy, "mkdir -p '%s' && cd '%s' && for x in *; do cat \"$x\" > '%s'/\"$x\"; done; chmod +x '%s'/llama-server", copied, llm, copied, copied);
  run(f, "copying", (char *[]){"/bin/sh", "-c", copy, NULL});
  snprintf(engine, sizeof engine, "%s/llama-server", copied);
  run(f, "copied engine", (char *[]){"/usr/bin/nice", "-n", "10", engine, "--list-devices", NULL});
  run(f, "clearing", (char *[]){"/usr/bin/xattr", "-dr", "com.apple.quarantine", llm, NULL});
  snprintf(engine, sizeof engine, "%s/llama-server", llm);
  run(f, "cleared engine", (char *[]){"/usr/bin/nice", "-n", "10", engine, "--list-devices", NULL});
  fprintf(f, "RESULT done\n");
  return 0;
}
