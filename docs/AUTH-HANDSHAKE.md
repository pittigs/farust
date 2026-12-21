# Authenticated key handshake (launcher plan phase 4b)

**Status: IMPLEMENTED (owner approved), not deployed.** The code is in `src/rendezvous_auth.rs`
(server and client halves), `src/ranked.rs` (key files) and the matchmaker store
(`src/rendezvous_match.rs`). Nothing here is deployed, and nothing may be deployed to kokuria (or
any other host) until the owner says so. See "As implemented" at the end for where the code
differs from the plan below.

## Why

Today (`src/rendezvous_match.rs`, `src/ranked.rs`) an install proves it owns a ranked name by
sending its 64-bit install key *in clear* inside every message that needs it
(`QueueJoin*`, `ProfileSet`, `ProfileExport`, social `Hello` / `PartyQueueJoin`, mod publish,
tournament and moderation requests). The rendezvous stores only a salted PBKDF2 hash of the key
(phase 4), but:

1. **The key travels in clear.** Anyone who can read one connection (shared Wi-Fi, a relay
   operator, a hostile hop) learns the key and can take the name over for good. The rendezvous
   wire has no TLS.
2. **A recorded message can be replayed.** A captured `QueueJoin` is valid forever.
3. **64 bits is too short.** A stolen store (salted PBKDF2, 4096 rounds) falls to a targeted
   offline search of a single name in the range of a well-funded attacker; the key also
   gives no margin against future hardware.

This design fixes 1 and 2 with a challenge-response and 3 with a longer key. It does **not**
add confidentiality: queue contents, names and listings stay readable on the wire (TLS is a
separate question, see "Not covered").

## Design

### Secrets

* `key` — random 128 bits, generated from the OS generator (phase 4's `random_bytes`), kept in
  `<data>/matchmaking/player.key` with the existing owner-only permissions.
* The server never learns `key`. Per name it stores `salt` (16 random bytes) and
  `verifier = PBKDF2-HMAC-SHA256(key, salt, rounds)` (rounds from the server, today 4096;
  the verifier replaces the current `v2$SALT$HASH` hash).
* The client derives the same `verifier` on demand (it needs `salt`, so the server sends it in
  the challenge) and uses it as the HMAC key. So the proof is **an HMAC under a key-derived
  secret**, as asked; the key itself is never sent.

### Message flow (one connection, any request that needs the name)

```
client                                   server
  AuthHello { name, wire = 2 }  ------->
                                <-------  AuthChallenge { salt, rounds, nonce }   (nonce: 16 fresh random bytes;
                                                                                    unclaimed name: fresh salt too)
  Request { ...the existing message,
            without its `key` field }  -->  (the request is held, not yet executed)
  AuthResponse { mac }          ------->
        mac = HMAC-SHA256(verifier, "farust-auth-v1\0" || nonce || name || SHA-256(encoded request))
                                <-------  the request's normal answer, or Error("authentication failed")
```

* The MAC covers the nonce (no replay, one use per connection), the name (no cross-name
  confusion) and a digest of the exact request (no splicing of a valid proof onto another
  request, e.g. `ProfileExport`).
* The server compares in constant time (`ct_eq`), counts failures per address (the existing
  moderation rate limits apply: `Action::ProfileAccess` etc.), and answers every failure with
  the same text, never saying whether the name exists.
* **First claim of a name** (no binding yet): the challenge carries a fresh salt, and the
  response adds `Enrol { verifier }` instead of proving anything; the server stores
  `(salt, verifier)`. This step still exposes the verifier to a passive observer of *that one*
  connection, which is the same exposure as today's first claim; later requests no longer
  expose anything. (Closing this needs TLS or a PAKE; see "Not covered".)

### Which messages change

All of them lose their `key: u64` field and gain the hello / challenge / response around them:

| Module | Messages (ids) |
| --- | --- |
| ranked queue (`rendezvous_match.rs`) | `QueueJoin` 29, `QueueJoinV2` 40, `QueueJoinV3` 113, `QueueJoinV4` 116 |
| profile | `ProfileSet` 44, `ProfileExport` 46 (and the owner's `ProfileQuery` when it reads private state) |
| reports | `MatchReport*` 36, 41, 114 (they identify a seat today by match token; unchanged unless the owner wants the key bound too) |
| social (`rendezvous_social.rs`) | `Hello`, `PartyQueueJoin` |
| mods (`rendezvous_mods.rs`) | publish / yank / unyank / delete / transfer |
| tournaments, moderation | requests that carry `key` |

New ids: `AuthHello` 129, `AuthChallenge` 130, `AuthResponse` 131, `AuthEnrol` 132,
`Rekey` 133 (below). The old messages keep their ids and shapes (the legacy path).

### Protocol numbers

* **Rendezvous wire:** `SERVER_WIRE_VERSION` 1 -> **2**. The existing `WireHello` /
  `WireWelcome` negotiation already tells a client the server's wire version before anything
  else, so the choice is made once per connection.
* **Lockstep `PROTOCOL_VERSION` does not change** (stays at 37 after the seatless dedicated
  server, phase 6): the game traffic between peers is untouched.
* `GameVersion { rules, protocol }` does not change. Auth is not part of a game version.

### Key length and migration to 128 bits

* New installs create a 128-bit key (32 hex digits). The recovery text becomes
  `FR2-xxxxxxxx-xxxxxxxx-xxxxxxxx-xxxxxxxx-cccc` with a 16-bit check so typos are caught by
  `farust key import`; the importer still reads the old 16-digit form.
* **Existing installs keep working and upgrade in place**, in one session, the first time they
  talk to a wire-2 server:
  1. The client authenticates with the old 64-bit key through the normal flow (its verifier
     is derived exactly as today, so the stored binding is accepted).
  2. In the same connection it sends `Rekey { new_salt, new_verifier }` with a MAC over the new
     values under the old verifier. The server replaces the binding atomically.
  3. Only after the `Ok` does the client write the new key (the old file is kept as
     `player.key.old` until the next successful authenticated request, then removed).
  A key is *replaced by fresh randomness*, never "extended": padding a 64-bit key adds no
  entropy, so the old key is retired, not reused.
* Names still bound with the phase-83 bijective hash (`Legacy`) are upgraded by the existing
  first-use path to `V2` first, then rekeyed as above.
* A name whose owner lost the key keeps today's answer: not recoverable (no e-mail, no
  accounts); the recovery file is the only way.

### Compatibility with the deployed server on kokuria

* The deployed server is wire 1. A new client talking to it sees `WireWelcome { wire: 1 }`
  (or no `WireHello` answer at all on very old builds) and **falls back to the legacy
  in-the-clear flow** with a visible notice ("this server does not support secure sign-in;
  your key is sent unprotected") and **never rekeys** against it (the 128-bit key would not
  fit the old `u64` field; the client keeps the 64-bit key as `player.key.legacy` for such
  servers).
* A new server accepts legacy requests during a transition window, per operator option
  `--auth legacy|both|require` (default `both`). `require` refuses wire-1 requests with a
  clear message naming the client version that supports the new flow.
* Order of rollout: (1) merge and release clients that speak both; (2) with the owner's explicit
  OK, deploy the new server with `--auth both`; (3) after most clients updated, `--auth require`.
  Step (2) is *not* part of any automated pipeline and needs the owner's go-ahead.
* A 64-bit-only client against a `require` server gets: "this server needs a newer game
  version for sign-in" (and the ranked queue is closed to it, unranked play is unaffected).

## Test plan

Unit (no network):
* MAC binds nonce, name and request digest: changing any of the three, or reusing a response on
  another connection (new nonce), fails.
* Constant-time comparison is used (`ct_eq`), and failure texts are identical for "wrong key",
  "unknown name" and "malformed response".
* `Rekey` replaces the binding atomically; a failed `Rekey` leaves the old one; the old key stops
  working afterwards; the verifier of the new key is not derivable from the old one.
* Key files: 128-bit generation from the OS generator, owner-only permissions, recovery text
  round trip with check digits, old 16-digit import still works, typos rejected.
* Store: `Legacy` -> `V2` -> rekeyed binding, on-disk formats read back.

Wire / integration (loopback rendezvous):
* Full flow for each changed message family (queue, profile, social, mods) with the key never
  appearing in any captured frame (scan the bytes of both directions).
* Replay: a recorded `AuthResponse` sent on a new connection is refused.
* New client vs wire-1 server: legacy fallback with the notice; no rekey.
* Old client vs `--auth both` server: works; vs `--auth require`: refused with the clear text.
* The fuzz corpus test (`fuzz_corpus_covers_every_message_id`) gets the new ids; the decoder
  fuzzers cover `AuthResponse` and `Rekey`.
* Failure limits: repeated failed responses from one address hit the moderation rate limit.

Not run automatically: anything against kokuria.

## Not covered (stated so nobody assumes it)

* **No confidentiality.** Names, queue state and listings are visible on the wire. Adding TLS to
  the rendezvous (with a pinned server key) would also close the first-claim exposure; it is
  a separate proposal because it changes the deployment (certificates).
* **Server-store compromise.** The verifier is a password-equivalent for HMAC: someone who
  steals the store can answer challenges for those names. A signature scheme (the server stores
  a public key only) removes this but needs a vetted Ed25519 implementation, which the project
  does not have today (it carries no crypto dependency). Proposed as a later step; the message
  flow above stays the same, only the response changes from an HMAC to a signature.
* Account recovery, multiple devices per name, key rotation on a schedule.

## Open points for the owner

1. HMAC under a verifier (this document) now, signatures later: agreed?
2. Rollout switch `--auth both` first: agreed? When may kokuria be updated?
3. Should match reports also carry the proof (today they rely on the match token)?
4. Wire number 2 for the rendezvous, lockstep 37 unchanged: agreed?

## As implemented

The flow, the MAC, the ids (129-133), `SERVER_WIRE_VERSION` 2 and `--auth legacy|both|require`
are as described above. Where the plan left a choice open, or the code differs, this is what was
done (always the more conservative option):

* **No new message per family.** The held request is the *existing* message with its `key` field
  set to 0 (the key bytes are simply absent from the wire; the MAC covers the frame). New ids are
  only the exchange itself: `AuthHello` 129, `AuthChallenge` 130, `AuthResponse` 131,
  `AuthEnrol` 132, `Rekey` 133, plus `AuthOk` 134 (the server's verdict, sent before the request's
  normal answer, so a client can tell "wrong key" from the request's own errors).
* **Challenge carries `bound`.** A client must know whether to prove or enrol, so the challenge
  says whether the name has a binding (the failure text stays one and the same for everything
  else: wrong key, bad MAC, replay, spliced request, someone else's name, malformed response).
* **Rekey is its own exchange**, not a tail on the request's connection: the held request *is*
  the `Rekey` (MAC under the old verifier covering the new salt and verifier), answered by
  `AuthOk`; the client then repeats the real request with the new key. Same security, no special
  case inside the long-lived queue and social streams.
* **Key files.** `player.key` holds the 128-bit key as 32 hex digits. An old 16-digit file is
  upgraded at the first load: the old key is written to `player.key.legacy` *first*, then
  `player.key` gets a fresh random key. The legacy file is **kept**, not removed after the next
  request: names bound under the old key are moved one by one (a name moves the first time it signs
  in to a wire-2 server), and wire-1 servers only know the old key. A fresh install has no
  legacy file: its 64-bit handle for wire-1 servers is a one-way derivative of the new key.
* **Per-name move.** The client tries the new key; if the server refuses, it proves the old key
  and sends `Rekey`, then retries. A name that was never bound is enrolled with the new key.
  Against a wire-1 server (or `--auth legacy`) there is no rekey and the old key goes out in the
  clear, with a one-time notice on stderr.
* **Phase-83 bindings (`Legacy`)** cannot answer a challenge (no verifier). The server says so
  and the client signs in once the old way (needs `--auth both`); that upgrades the binding to
  `v2`, and the next sign-in rekeys. In `require` mode such a name's owner is told in words
  (`require` refuses the old flow).
* **Profile export of an unclaimed name** still answers empty *without* binding the name (the
  proof is checked under the offered verifier, but it is not stored).
* **Handles.** The rest of the client still passes a `u64` key around: it is the *handle* of the
  install (its legacy key); the 128-bit key is found by handle
  (`register_install_key`). `FARUST_MM_KEY` keeps its old meaning (a 64-bit developer key whose
  128-bit key is derived from it; 32 hex digits after `0x` select a full key).
* **Recovery text.** New files start with `FARUST-KEY-RECOVERY 2` and carry
  `key=FR2-xxxxxxxx-xxxxxxxx-xxxxxxxx-xxxxxxxx-cccc` (16-bit check) and `legacy=` (the old key,
  if any). Old (`FARUST-KEY-RECOVERY 1`, 16 digits) files still import: they restore the old key
  as the legacy key and the install gets a fresh 128-bit key.
* **Rate limits.** `AuthAttempt` (600/min per address) counts hellos; `AuthFail` (30/min per
  address) counts failures and answers with the rate-limit text once exceeded.
* **Wire probe.** A wire-1 `WireHello` is still answered in every mode (unranked play, lobbies
  and the server list keep working for old clients; only requests that would carry a key are
  refused by `require`). A wire-2 client probing a wire-1 server retries in wire 1.
* **Server flag.** `farust rendezvous --auth legacy|both|require` (default `both`). In `legacy`
  mode the server answers the exchange like a build that predates it.

Not covered, as before: confidentiality, server-store compromise (the verifier is a password
equivalent for the HMAC), recovery of a lost key. The first claim of a name still shows its
verifier to a passive observer of that one connection.
