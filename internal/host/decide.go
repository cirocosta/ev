package host

import (
	"context"
	"fmt"

	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/internal/typesafe"
)

func serviceDecider(
	store *providerconfig.Store,
	budget *routine.Scheduler,
	client typesafe.Client,
) tool.Decider {
	return func(ctx context.Context, request typesafe.Request) (typesafe.Response, error) {
		var response typesafe.Response
		err := budget.RunExplicit(ctx, func(ctx context.Context) error {
			connection, _, err := store.Resolve("decisions")
			if err != nil {
				return fmt.Errorf(
					"select and enable Typesafe under Settings > Defaults > Decisions: %w",
					err,
				)
			}
			key, err := store.KeyFor(connection)
			if err != nil {
				return fmt.Errorf(
					"configure Typesafe credentials under Settings > Providers: %w",
					err,
				)
			}
			response, err = client.Decide(ctx, key, request)
			return err
		})
		return response, err
	}
}
