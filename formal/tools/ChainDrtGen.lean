import WeftGov
import WeftGov.DrtCase

/-!
# ChainDrtGen — test vectors for replicated-event acceptance against `WeftGov.Chain`

Run from `formal/`:
`lake env lean --run tools/ChainDrtGen.lean ../crates/clawft-kernel/tests/data/chain_replica_drt_v1.txt`

The model's hash parameter is real SHAKE-256 here (written out below, checked by the Rust side
reaching the same head hash), so the vectors also pin the byte layout of the hash preimage.

A case is a chain holding one genesis event and up to ten deliveries. Each delivery starts as the
honest next event and gets one defect (or none), then a proof with one defect (or none). Even cases
deliver one event at a time (`acceptSigned`); odd cases send the same events as one batch
(`applyBatch`), built on one another.

Lines: `SEED hex`, `CASES n`, `BLOCK_SIZE n`, `GOLD index encoding outcomes length headhash`,
`BLOCK index fnv1a64` over the outcome codes, the log length and the head hash of each case.
-/

open WeftGov WeftGov.Drt WeftGov.Chain

/-! ## SHAKE-256, 32 bytes out -/

def rotl (x : UInt64) (n : Nat) : UInt64 :=
  if n == 0 then x else (x <<< n.toUInt64) ||| (x >>> (64 - n).toUInt64)

/-- One step of the round-constant LFSR of FIPS 202. -/
def lfsr (r : Nat) : Nat := if r &&& 0x80 != 0 then ((r <<< 1) ^^^ 0x71) &&& 0xFF else r <<< 1

def keccakF (st : Array UInt64) : Array UInt64 := Id.run do
  let mut a := st
  let mut r := 1
  for _ in [0:24] do
    let c := (Array.range 5).map fun x => a[x]! ^^^ a[x + 5]! ^^^ a[x + 10]! ^^^ a[x + 15]! ^^^ a[x + 20]!
    a := (Array.range 25).map fun i => a[i]! ^^^ c[(i + 4) % 5]! ^^^ rotl c[(i + 1) % 5]! 1
    let mut x := 1
    let mut y := 0
    let mut cur := a[1]!
    for t in [0:24] do
      let nx := y
      let ny := (2 * x + 3 * y) % 5
      x := nx
      y := ny
      let i := x + 5 * y
      let old := a[i]!
      a := a.set! i (rotl cur (((t + 1) * (t + 2) / 2) % 64))
      cur := old
    let b := a
    a := (Array.range 25).map fun i =>
      let row := i / 5 * 5
      b[i]! ^^^ ((~~~ b[row + (i + 1) % 5]!) &&& b[row + (i + 2) % 5]!)
    for j in [0:7] do
      if r &&& 1 == 1 then a := a.set! 0 (a[0]! ^^^ ((1 : UInt64) <<< (2 ^ j - 1).toUInt64))
      r := lfsr r
  a

def rate : Nat := 136

def shake256 (msg : List UInt8) : Hash := Id.run do
  let mut m := msg.toArray.push 0x1F
  while m.size % rate != 0 do m := m.push 0
  m := m.set! (m.size - 1) (m[m.size - 1]! ||| 0x80)
  let mut st : Array UInt64 := Array.replicate 25 0
  for b in [0:m.size / rate] do
    for i in [0:rate] do
      let v := m[b * rate + i]!.toUInt64 <<< (8 * (i % 8)).toUInt64
      st := st.modify (i / 8) (· ^^^ v)
    st := keccakF st
  let out := st
  Vector.ofFn fun i => (out[i.val / 8]! >>> (8 * (i.val % 8)).toUInt64).toUInt8

/-! ## Cases -/

def seed : UInt64 := 0x4134434841494E31
def blockSize : Nat := 32
def blocks : Nat := 64
def goldCount : Nat := 128

/-- A payload is a number `n`: the JSON object `{"n":<n>}`, except 5, which is `null`, and 6, which
is `{"tree_root_hash":"ff"}`. -/
def crypto : Crypto Nat := ⟨shake256, fun n => utf8 (if n == 5 then "null"
  else if n == 6 then "{\"tree_root_hash\":\"ff\"}" else s!"\{\"n\":{n}}")⟩

instance : Payload Nat := ⟨(· == 6)⟩

/-- Whitespace put around a reserved name; the last entry is not whitespace. -/
def pads : List String := ["", " ", "\t\n", "\u00a0", "\u3000", "\u0085", "\u2028", "\u200b"]

def sources : List String := ["mesh", "kernel", "governance", "chain"]
def kinds : List String := ["peer.join", "boot", "gate.deny", "config.set"]

structure Delivery where
  /-- 0-6 honest, 7 the ADR-129 cutover marker, 8 sequence +1, 9 other chain, 10 wrong prev, 11 forged hash, 12 forged payload
  hash (rehashed), 13 edited payload, 14 reserved source, 15 reserved kind, 16 fork, 17 replay,
  18 replay with edited unhashed fields, 19 edited source without rehash, 20 NUL in the source,
  21 NUL in the kind, 22 a name a node folds (or a near miss), 23 a `tree_root_hash` payload. -/
  defect  : Nat
  /-- 0-11 good, 12 unknown signer, 13 signature over another head, 14 another sequence,
  15 another chain. -/
  proof   : Nat
  source  : Nat
  kind    : Nat
  payload : Nat
  secs    : Nat
  rule    : Nat
  pad     : Nat
  pick    : Nat
  deriving Inhabited

def drawDelivery : Gen Delivery := do
  let defect ← draw 24
  let proof ← draw 16
  let source ← draw 4
  let kind ← draw 4
  let payload ← draw 6
  let secs ← draw 100000
  let rule ← draw 3
  let pad ← draw 8
  let pick ← draw 60
  pure ⟨defect, proof, source, kind, payload, secs, rule, pad, pick⟩

def drawMany : Nat → Gen (List Delivery)
  | 0 => pure []
  | n + 1 => do
    let d ← drawDelivery
    let rest ← drawMany n
    pure (d :: rest)

def caseAt (i : Nat) : List Delivery :=
  ((do let n ← draw 10; drawMany (n + 1)).run' (mix (seed + i.toUInt64))).run

def Delivery.enc (d : Delivery) : String :=
  ".".intercalate ([d.defect, d.proof, d.source, d.kind, d.payload, d.secs, d.rule, d.pad, d.pick].map
    toString)

abbrev Ev := Event Nat

def rehash (e : Ev) : Ev := { e with hash := shake256 e.preimage }

def flipBit (h : Hash) : Hash := h.set 0 (h[0] ^^^ 1)

def baseTime : Nat := 1700000000

def cid : UInt32 := 7

def genesis : Ev :=
  rehash ⟨0, cid, baseTime.toUInt64, 0, zeroHash, zeroHash, zeroHash, "chain", "genesis", none, none, none⟩

instance : Inhabited Ev := ⟨genesis⟩

/-- What defect 22 names: every folded source, kind and pair, then two near misses. An empty side
keeps the drawn one. -/
def foldedNames : List (String × String) :=
  [("store.client", ""), ("spatial_bvh", ""), ("", "identity.key_rotation"), ("", "project.genesis"),
   ("tree", "tree.checkpoint"), ("tree", "checkpoint"), ("placement", "config.set"),
   ("placement", "peer.join"), ("tree", "boot")]

/-- The honest event after `log` (newest first), before any defect. `payload` 0 is none. -/
def Delivery.honest (d : Delivery) (tip : Ev) : Ev :=
  let payload := if d.payload == 0 then none else some d.payload
  rehash
    { seq := tip.seq + 1, chainId := cid, secs := (baseTime + d.secs).toUInt64, subsec := 0
      prev := tip.hash, hash := zeroHash, payloadHash := crypto.payloadHash payload
      source := sources[d.source]!, kind := kinds[d.kind]!, payload := payload
      idem := if d.pick % 5 == 0 then some (Vector.replicate 32 d.pick.toUInt8) else none
      ruleHash := if d.rule == 0 then some (Vector.replicate 32 d.pick.toUInt8) else none }

/-- `log` is newest first and never empty. -/
def Delivery.event (d : Delivery) (log : List Ev) : Ev :=
  let e := d.honest log.head!
  let old := log.reverse[d.pick % log.length]!
  let padded (s : String) := pads[d.pad]! ++ s ++ pads[d.pad]!
  match d.defect with
  | 7 => rehash { e with source := "chain", kind := "pq.cutover" }
  | 8 => rehash { e with seq := e.seq + 1 }
  | 9 => rehash { e with chainId := cid + 1 }
  | 10 => rehash { e with prev := flipBit e.prev }
  | 11 => { e with hash := flipBit e.hash }
  | 12 => rehash { e with payloadHash := flipBit e.payloadHash }
  | 13 => { e with payload := some 99 }
  | 14 => rehash { e with source := padded reservedSources[d.pick % 3]! }
  | 15 => rehash { e with kind := padded reservedKinds[d.pick % 3]! }
  | 16 => rehash { old with kind := "forked", secs := old.secs + 1 }
  | 17 => old
  | 18 => { old with subsec := 5, idem := some zeroHash }
  | 19 => { e with source := "forged" }
  | 20 => rehash { e with source := e.source ++ "\x00x" }
  | 21 => rehash { e with kind := e.kind ++ "\x00x" }
  | 22 =>
    let (source, kind) := foldedNames[d.pick % 9]!
    rehash { e with
      source := if source == "" then e.source else padded source
      kind := if kind == "" then e.kind else padded kind }
  | 23 => rehash { e with payload := some 6, payloadHash := crypto.payloadHash (some 6) }
  | _ => e

/-- A signature is who signed and what. -/
structure Sig where
  known : Bool
  msg   : List UInt8

def verify (s : Sig) (m : List UInt8) : SigCheck :=
  if !s.known then .unknown else if s.msg == m then .ok else .bad

def Delivery.sign (d : Delivery) (e : Ev) : ReplicaProof Sig :=
  let seq := if d.proof == 14 then e.seq + 1 else e.seq
  let c := if d.proof == 15 then e.chainId + 1 else e.chainId
  let signedHash := if d.proof == 13 then flipBit e.hash else e.hash
  ⟨c, seq, e.hash, ⟨d.proof != 12, headMessage c seq signedHash⟩⟩

def refusalCode : Refusal → Nat
  | .reserved => 1
  | .present => 2
  | .fork => 3
  | .chainId => 4
  | .gap => 5
  | .prevHash => 6
  | .payloadHash => 7
  | .eventHash => 8
  | .headMismatch => 9
  | .notLinked => 10
  | .unknownSigner => 11
  | .badSignature => 12
  | .nulName => 13

def start : State Nat := ⟨cid, [genesis], genesis.hash, 1⟩

def oneByOne (ds : List Delivery) : State Nat × List Nat :=
  ds.foldl (init := (start, [])) fun (s, codes) d =>
    let e := d.event s.log
    match acceptSigned crypto verify s (d.sign e) e with
    | .ok s' => (s', codes ++ [0])
    | .error r => (s, codes ++ [refusalCode r])

/-- The batch the deliveries spell out, oldest first. A replayed or forked event would restart the
batch from an old sequence, so those defects read as honest here. -/
def batch (ds : List Delivery) : List Ev :=
  let log := ds.foldl (init := [genesis]) fun log d =>
    let d := if 16 ≤ d.defect && d.defect ≤ 18 then { d with defect := 0 } else d
    d.event log :: log
  log.reverse.tail

/-- A batch starts at the genesis event (an overlap) when the last draw is even. Only the last
delivery's proof defect counts. Defects 7-13 and 19-23 are kept with probability about 1/4 so that long
batches get through. Codes: `[20 + applied, stopped sequence or 0]`, or `[refusal]`. -/
def asBatch (ds : List Delivery) : State Nat × List Nat :=
  let soften (d : Delivery) : Delivery :=
    if (7 ≤ d.defect && d.defect ≤ 13 || 19 ≤ d.defect) && d.pick % 4 != 0 then { d with defect := 0 } else d
  let last := ds.getLast!
  let es := batch (ds.map soften)
  let es := if last.pick % 2 == 0 then genesis :: es else es
  match applyBatch crypto verify start (last.sign es.getLast!) es with
  | (s, .refused r) => (s, [refusalCode r])
  | (s, .done n stop) => (s, [20 + n, (stop.map (·.toNat)).getD 0])

def outcome (i : Nat) : State Nat × List Nat :=
  if i % 2 == 0 then oneByOne (caseAt i) else asBatch (caseAt i)

def hexByte (b : UInt8) : String :=
  let s := hex b.toUInt64
  if s.length == 1 then "0" ++ s else s

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "usage: ChainDrtGen <output file>")
  let out ← IO.FS.Handle.mk path .write
  out.putStrLn "# Generated by formal/tools/ChainDrtGen.lean. Do not edit by hand."
  out.putStrLn s!"SEED {hex seed}"
  out.putStrLn s!"CASES {blocks * blockSize}"
  out.putStrLn s!"BLOCK_SIZE {blockSize}"
  let mut blockLines : Array String := #[]
  let mut hist : Array Nat := Array.replicate 40 0
  for b in [0:blocks] do
    let mut h := fnvInit
    for j in [0:blockSize] do
      let i := b * blockSize + j
      let (s, codes) := outcome i
      if i < goldCount then
        let enc := ",".intercalate ((caseAt i).map Delivery.enc)
        let head := String.join (s.lastHash.toList.map hexByte)
        out.putStrLn s!"GOLD {i} {enc} {".".intercalate (codes.map toString)} {s.log.length} {head}"
      for c in codes do h := fnv h c
      h := fnv h s.log.length
      for x in s.lastHash.toList do h := fnv h x.toNat
      for c in (if i % 2 == 0 then codes else codes.take 1) do hist := hist.modify c (· + 1)
    blockLines := blockLines.push s!"BLOCK {b} {hex h}"
  for l in blockLines do out.putStrLn l
  IO.println s!"cases={blocks * blockSize} codes={hist}"
