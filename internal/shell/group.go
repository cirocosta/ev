package shell

import (
	"context"
	"os/exec"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// groupRunning excludes zombies: kill(0) alone can keep an orphaned group
// busy forever on hosts whose init does not promptly reap children.
// descendants that leave this process group are outside the manager's scope.
func groupRunning(pgid int) bool {
	if syscall.Kill(-pgid, 0) == syscall.ESRCH {
		return false
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	output, err := exec.CommandContext(ctx, "/bin/ps", "-A", "-o", "pgid=,stat=").Output()
	if err != nil {
		// a failed inspection must not release a writer's work lease.
		return true
	}
	return liveGroup(string(output), strconv.Itoa(pgid))
}

func liveGroup(output, pgid string) bool {
	for line := range strings.SplitSeq(output, "\n") {
		fields := strings.Fields(line)
		if len(fields) == 2 && fields[0] == pgid && !strings.HasPrefix(fields[1], "Z") {
			return true
		}
	}
	return false
}
