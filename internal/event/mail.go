package event

import portable "github.com/cirocosta/ev/sdk/go/event"

// TypeMail accepts peer data without scheduling work.
const TypeMail = portable.TypeMail

type (
	// SessionAddress identifies a session on one machine.
	SessionAddress = portable.SessionAddress
	// EvidenceRef pins a public source projection.
	EvidenceRef = portable.EvidenceRef
	// SharedEvidence is a verified frozen excerpt.
	SharedEvidence = portable.SharedEvidence
	// Mail is the canonical attributed peer envelope.
	Mail = portable.Mail
	// MailState is a receipt folded from the journal.
	MailState = portable.MailState
)

// Digest identifies exact bytes without exposing their content.
func Digest(data []byte) string { return portable.Digest(data) }
