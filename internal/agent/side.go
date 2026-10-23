package agent

import (
	"context"
	"errors"
	"strings"

	"github.com/cirocosta/ev/internal/llm"
)

// SideQuestioner is an optional runtime path that never runs tools or records
// into its source session. The caller supplies an independent request slice.
type SideQuestioner interface {
	SideQuestion(context.Context, llm.Request) (llm.Response, error)
}

const maxSideAnswer = 64 << 10

// SideQuestion answers directly, without the normal tool or compaction loop.
func (n Native) SideQuestion(ctx context.Context, request llm.Request) (llm.Response, error) {
	return n.RecordedAside(ctx, request, nil)
}

// RecordedAside streams a bounded answer without constructing tools.
func (n Native) RecordedAside(
	ctx context.Context,
	request llm.Request,
	output llm.Stream,
) (llm.Response, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stream := sideStream{cancel: cancel, output: output}
	request.Tools = nil
	response, err := n.Provider.Complete(ctx, request, &stream)
	if stream.bytes > maxSideAnswer || len(response.Message.Text) > maxSideAnswer {
		return llm.Response{}, errors.New("side answer exceeds 64 KiB; ask a narrower question")
	}
	if err != nil {
		return llm.Response{}, err
	}
	if err := ctx.Err(); err != nil {
		return llm.Response{}, err
	}
	if err := checkSideAnswer(response.Message); err != nil {
		return llm.Response{}, err
	}
	return response, nil
}

func checkSideAnswer(message llm.Message) error {
	if len(message.ToolCalls) > 0 {
		return errors.New(
			"the side question requested tools; ask a question answerable from recorded context",
		)
	}
	if strings.TrimSpace(message.Text) == "" || message.Phase == "commentary" ||
		message.Phase == "partial_answer" {
		return errors.New("the side question returned no final answer; try a narrower question")
	}
	return nil
}

// sideStream bounds streamed text without broadcasting into the main turn.
type sideStream struct {
	output llm.Stream
	bytes  int
	cancel context.CancelFunc
}

func (s *sideStream) Text(delta string) {
	s.bytes += len(delta)
	if s.output != nil && s.bytes <= maxSideAnswer {
		s.output.Text(delta)
	}
	if s.bytes > maxSideAnswer {
		s.cancel()
	}
}

func (s *sideStream) Thinking() {
	if s.output != nil {
		s.output.Thinking()
	}
}
