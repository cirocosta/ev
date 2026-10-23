# ev Go SDK

Import `github.com/cirocosta/ev/sdk/go` to call an ev server over HTTP. The SDK owns
transport, API values, and event decoding; it does not import the server module.
It uses the standard library and does not start a server automatically.

## Use a checkout

Until coordinated module versions are published, use a local SDK replacement in
your own Go module. From that module directory, replace `/path/to/ev` with the
absolute checkout path:

```sh
go mod edit -require=github.com/cirocosta/ev/sdk/go@v0.0.0
go mod edit -replace=github.com/cirocosta/ev/sdk/go=/path/to/ev/sdk/go
```

The SDK requires the Go version declared in its `go.mod`. The replacement needs
only `sdk/go`, without the root server module or a `go.work` file. Future SDK tags
use the repository prefix `sdk/go/vX.Y.Z`; this checkout does not claim an
unpublished module version is available from the public module proxy.

## Check a server and follow a session

Save this complete program as `main.go` in your module:

```go
package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/signal"

	evclient "github.com/cirocosta/ev/sdk/go"
	"github.com/cirocosta/ev/sdk/go/event"
)

func main() {
	if len(os.Args) != 3 {
		fmt.Fprintln(os.Stderr, "usage: example SOCKET SESSION_ID")
		os.Exit(2)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	client := evclient.Socket(os.Args[1], "example-client")
	info, err := client.Check(ctx)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	fmt.Printf("server API %d, build %s\n", info.API, info.Build)
	err = client.Follow(ctx, evclient.FollowOptions{
		Session: os.Args[2],
	}, func(e event.Event) error {
		_, err := fmt.Printf("%d %s\n", e.Seq, e.Type)
		return err
	})
	if err != nil && !errors.Is(err, context.Canceled) {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
```

Run it against an existing session, then press Ctrl-C to stop:

```sh
GOWORK=off go run . "$EV_STATE/ev.sock" SESSION_ID
```

Set `EV_STATE` to the running server's state directory and replace `SESSION_ID`
with an ID from `ev sessions`. `Check` verifies the API version. Optional features
also require the matching entry in `info.Capabilities`. The example observes the
session without claiming control.

To connect remotely, construct `evclient.Remote(serverURL, token, clientID)` and
handle its returned error. It accepts HTTP(S), disables proxy use, and refuses
redirects so credentials stay bound to the selected endpoint. A remote token does
not authorize operations restricted to the local Unix socket.

## Public packages and behavior

| Package | Owns |
|---|---|
| `sdk/go` (package `client`) | HTTP calls, errors, transport constructors, streaming and reconnects |
| `sdk/go/api` | Request/response values and API compatibility constants |
| `sdk/go/event` | Event payloads and the single shared event fold |
| `sdk/go/message` | Provider-neutral conversation values, attachment references and token usage |
| `sdk/go/skill` | Skill metadata |
| `sdk/go/presentation` | Shared pure call hints and reply validation |

Ordinary calls have a 30-second deadline. Side questions use a two-minute client
deadline, project creation uses ten minutes, and event streams have no overall
timeout.
Follow callbacks receive persisted events and live frames; pings are consumed by
the SDK. Set `FollowOptions.After` when resuming from a retained persisted cursor.
Read the [streaming and retry contract](../../api/streaming.md) before adding your
own persistence or mutation retries.

The [HTTP contract](../../api/README.md) also documents raw-body operations,
local-only access, capabilities, and browser limitations. SDK methods cover the
existing Go client's operations; OpenAPI describes the complete server route set.

Run standalone checks from `sdk/go`:

```sh
GOWORK=off go test -race ./...
GOWORK=off go vet ./...
```
