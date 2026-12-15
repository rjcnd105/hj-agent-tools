------------------------------- MODULE Inbox -------------------------------
EXTENDS Naturals

\* One question, one replacement. For each answer the two windows are
\* numbered in acquisition order. A token is unique across both answers.
VARIABLES revision, phase, grant, submissions, receipt, effects
vars == <<revision, phase, grant, submissions, receipt, effects>>
Windows == 1..2
Token(w) == 2 * revision + w
Current == Token(grant)

Init ==
    /\ revision = 0 /\ phase = "open" /\ grant = 0
    /\ submissions = {} /\ receipt = 0 /\ effects = 0

Answer ==
    /\ revision < 2
    /\ revision' = revision + 1 /\ phase' = "waiting" /\ grant' = 0
    /\ receipt' = 0 /\ effects' = 0
    /\ UNCHANGED submissions

Claim(w) ==
    /\ phase = "waiting" /\ w = grant + 1
    /\ phase' = "claimed" /\ grant' = w
    /\ UNCHANGED <<revision, submissions, receipt, effects>>

Expire ==
    /\ phase = "claimed" /\ grant < 2
    /\ phase' = "waiting"
    /\ UNCHANGED <<revision, grant, submissions, receipt, effects>>

\* A receiver discards a repeated delivery_id, not a repeated token.
Send(w) ==
    /\ phase = "claimed" /\ Token(w) = Current
    /\ Current \notin submissions
    /\ submissions' = submissions \cup {Current}
    /\ effects' = IF \E i \in Windows : Token(i) \in submissions
                  THEN effects ELSE effects + 1
    /\ UNCHANGED <<revision, phase, grant, receipt>>

Record(token) ==
    /\ phase = "claimed" /\ token = Current
    /\ receipt' = token /\ phase' = "sent"
    /\ UNCHANGED <<revision, grant, submissions, effects>>

Confirm ==
    /\ phase = "sent" /\ phase' = "delivered"
    /\ UNCHANGED <<revision, grant, submissions, receipt, effects>>

Next ==
    \/ Answer \/ Expire \/ Confirm
    \/ \E w \in Windows : Claim(w) \/ Send(w)
    \/ \E token \in submissions : Record(token)
    \/ phase = "delivered" /\ UNCHANGED vars

FencedReceipt == receipt = 0 \/ receipt = Current
AtMostOneEffect == effects <= 1
DeliveredHasReceipt == phase = "delivered" => receipt \in submissions /\ effects = 1
=============================================================================
