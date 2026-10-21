package cli

import "errors"

func planningChoice(args []string) (bool, error) {
	if len(args) == 0 {
		return true, nil
	}
	if len(args) == 1 {
		switch args[0] {
		case "on":
			return true, nil
		case "off":
			return false, nil
		}
	}
	return false, errors.New("usage: /plan [on|off]")
}

func (s *attachment) planning(args []string) {
	enabled, err := planningChoice(args)
	if err != nil {
		s.report(err)
		return
	}
	client := s.ui.target.client
	s.async(func() error { return client.SetPlanning(s.ctx, s.id, enabled) }, func(err error) {
		s.report(err)
		if err == nil && enabled {
			s.ui.print(
				"ev: plan document: .ev.local/plans/%s.md\nSend a message to draft or discuss it. /plan off returns to normal\n",
				s.id,
			)
		}
	})
}
