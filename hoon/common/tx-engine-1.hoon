/=  v0  /common/tx-engine-0
/=  *  /common/zeke
/=  *  /common/h-zoon
|%
::  import
++  hash  hash:v0
++  schnorr-pubkey  schnorr-pubkey:v0
++  sig  sig:v0
++  schnorr-signature  schnorr-signature:v0
++  schnorr-seckey  schnorr-seckey:v0
++  page-number  page-number:v0
++  coins  coins:v0
++  source  source:v0
++  tx-id  tx-id:v0
++  block-id  block-id:v0
++  bignum  bignum:v0
++  bn  bignum
++  page-msg  page-msg:v0
++  proof  proof:v0
+$  ai-blake  @uxblake  ::  32-byte BLAKE3 digest, little-endian atom bytes
+$  ai-pow-nonce  [len=@ud data=@uxaipownonce]  ::  Rust-owned AI-PoW nonce bytes
+$  ai-ext2   @uxfelt  ::  Goldilocks degree-2 scalar: low 8 bytes c0, high 8 bytes c1
+$  ai-ext2s  @uxfelts ::  Packed sequence of ai-ext2 scalars, 16 bytes per scalar
+$  ai-ext2-vec
  $:  len=@ud
      data=ai-ext2s
  ==
+$  ai-pow-commitments
  $:  h-a-chunk=ai-blake
      h-b-chunk=ai-blake
  ==
+$  ai-pow-public-inputs
  $:  cumsum=[c0=@sd c1=@sd c2=@sd c3=@sd]
      jackpot=[j0=@ud j1=@ud j2=@ud j3=@ud j4=@ud j5=@ud j6=@ud j7=@ud j8=@ud j9=@ud j10=@ud j11=@ud j12=@ud j13=@ud j14=@ud j15=@ud]
      hash-a=ai-blake
      hash-b=ai-blake
      job-key=ai-blake
      commitment-hash=ai-blake
      hash-jackpot=ai-blake
  ==
+$  ai-proof-node
  $%  [%n ~]
      [%b value=?]
      [%u value=@ud]
      [%i data=@]
      [%ext2 value=ai-ext2]
      [%ext2s len=@ud data=ai-ext2s]
      [%bytes len=@ud data=@]
      [%u64s len=@ud data=@]
      [%i64s len=@ud data=@]
      [%seq items=*]
      [%map entries=*]
      [%none ~]
      [%some value=*]
  ==
+$  ai-proof-bytes-envelope  [%bytes len=@ud data=@]
+$  ai-recursive-certificate  ai-proof-node
+$  ai-pow-certificate
  $:  version=@ud
      params=[m=@ud k=@ud n=@ud noise-rank=@ud tile=@ud difficulty-bits=@ud]
      found-idx=@ud
      trace-height=@ud
      commitments=ai-pow-commitments
      public-inputs=ai-pow-public-inputs
      certificate=ai-recursive-certificate
  ==
+$  ai-pow-certificate-envelope
  $:  version=@ud
      params=[m=@ud k=@ud n=@ud noise-rank=@ud tile=@ud difficulty-bits=@ud]
      found-idx=@ud
      trace-height=@ud
      commitments=*
      public-inputs=*
      certificate=*
  ==
+$  ai-pow-artifact-envelope
  $:  nonce=ai-pow-nonce
      certificate=ai-pow-certificate-envelope
  ==
+$  ai-pow-artifact
  $:  nonce=ai-pow-nonce
      certificate=ai-pow-certificate
  ==
+$  pow-artifact
  *
::
::  AI-PoW artifact resource limits mirrored from the Rust consensus decoder.
::  Hoon only performs cheap top-level shape and declared-byte checks before it
::  jams or hashes the artifact; the mandatory verifier jet owns full decoding.
++  ai-pow-max-atom-bytes  1.048.576
++  ai-pow-max-artifact-jam-bytes  4.194.304
++  ai-pow-max-artifact-jam-size  ^~((mul 8 ai-pow-max-artifact-jam-bytes))
++  ai-pow-max-compact-certificate-bytes  150.000
::
++  ai-pow-compact-certificate-ok
  |=  node=*
  ^-  ?
  =/  bytes=(unit ai-proof-bytes-envelope)  ((soft ai-proof-bytes-envelope) node)
  ?~  bytes
    %.n
  ?&  (lte (met 3 data.u.bytes) len.u.bytes)
      (lth len.u.bytes ai-pow-max-compact-certificate-bytes)
  ==
::
++  ai-pow-artifact-resource-ok
  |=  pow=*
  ^-  ?
  ?.  ?=([%ai-pow *] pow)
    %.n
  =/  art=(unit ai-pow-artifact-envelope)  ((soft ai-pow-artifact-envelope) +.pow)
  ?~  art
    %.n
  =/  nonce=ai-pow-nonce  nonce.u.art
  =/  cert=ai-pow-certificate-envelope  certificate.u.art
  ?&  (gth len.nonce 0)
      (lte (met 3 data.nonce) len.nonce)
      (lte len.nonce ai-pow-max-atom-bytes)
      (ai-pow-compact-certificate-ok certificate.cert)
  ==
::
++  ai-pow-artifact-size
  |=  pow=*
  ^-  size
  ?.  (ai-pow-artifact-resource-ok pow)
    ai-pow-max-artifact-jam-size
  =/  actual=size  (compute-size-jam pow)
  ?:  (lte actual ai-pow-max-artifact-jam-size)
    actual
  ai-pow-max-artifact-jam-size
++  reason
  |$  object
  (each object term)
::
::  $protocol-fund-address: lock-script hash that receives the 20% protocol-fund
::  share of every post-activation coinbase (014-aletheia, zk-asert-phase
::  onward). The lock-root of a 3-of-4 multisig over the four pkhs in
::  /asert-protocol-lock-fund.txt at the repo root; spending the fund
::  therefore requires three of four signatures.
::
::  Computed once by /scripts/generate-fund-address.hoon and pasted in
::  here as a base58 literal. Re-run that script after any change to
::  the participant set, the threshold, or the lock-script structure
::  to regenerate the value below. The pin is enforced by
::  test-protocol-fund-address-is-3-of-4-multisig in
::  /tests/dumb/mod/unit/coinbase-split.
++  protocol-fund-address
  ^-  hash
  (from-b58:hash '9EhcJiGhAPcWLYrR9DL4ZPjU2Z9XT6FT2ZFkEEwmSQv7ES2TMC7p6Up')
::
::  $fund-note-firstname: the on-chain first-name (-.name) shared by every
::  protocol-fund coinbase note. +make-name:coinbase wraps the coinbase-split
::  key (here +protocol-fund-address, itself a 3-of-4 multisig lock-root) as a single
::  %pkh primitive plus the coinbase timelock, then takes the nname:
::
::    note-lock      = ~[[%pkh m=1 {protocol-fund-address}] coinbase-tim-lp]
::    note-lock-root = (hash:lock note-lock)
::    first-name     = (first:nname note-lock-root)
::
::  Because the wrapped %pkh value is a lock-root (not the hash of any pubkey),
::  the literal lock is unsatisfiable. +check:check-context special-cases this
::  first-name and routes spends to the real 3-of-4 multisig instead. The
::  value is parent-block-independent, so it is the same constant for every
::  fund note. Computed by /scripts/generate-fund-note-name.hoon; pinned by
::  test-fund-note-firstname in /tests/dumb/mod/unit/coinbase-split.
++  fund-note-firstname
  ^-  hash
  (from-b58:hash '8TvVfU7sbFoY8qV53ffUdBag7Kcqw8LXjsnYgY71nQ1biWE6giRYzkn')
::
::  $fund-multisig-lock: the real 3-of-4 multisig spend-condition that
::  +protocol-fund-address is the lock-root of -- i.e. the preimage a fund spend must
::  reveal so +check-multisig-lock's bind ((hash:lock sc) == protocol-fund-address)
::  passes. Listed here as the single source of truth for the four
::  participant pkhs so the wallet can construct the spend (it cannot recover
::  the participant set from the +protocol-fund-address hash alone). Invariant:
::  (hash:lock fund-multisig-lock) == protocol-fund-address, pinned by
::  test-fund-multisig-lock-binds-protocol-fund-address in coinbase-split.
++  fund-multisig-lock
  ^-  spend-condition
  =/  pkhs=(list hash)
    :~  (from-b58:hash '7pGXggKU1AWk3d3wqX2kpKUatTqT68Cv8SQfGzGRQvJvYnQBvagSSjT')
        (from-b58:hash '8Mc1U7kdujhPoEwog1BfNsFDtRp8St8UQCHk84iaLdhP4cX9a2CT1MU')
        (from-b58:hash 'DAvp9ffoyNTBqAudZN29qc6s8GZfvvvAGvAfEFrqQsCVgSSSkg1SaSm')
        (from-b58:hash '9LK7wEcQsmRpEot4qFaV9bwjSE9ZD6tB1kWbgNsFkDa2LEpvBV9WGY3')
    ==
  [%pkh [m=3 (z-silt pkhs)]]~
::
::  +post-asert-activation: 014-aletheia activation predicate, 2-arg form.
::    Returns %.y when `height` is at or past the puzzle's asert-phase boundary.
::    The 1-arg wrappers in /common/tx-engine close over the kernel's
::    blockchain-constants; this 2-arg form is for callers (like
::    +new-candidate below) that already have the asert-phase as a separate
::    parameter rather than via blockchain-constants. Both forms share
::    the same inclusive activation boundary.
++  post-asert-activation
  |=  [height=@ asert-phase=@]
  ^-  ?
  (gte height asert-phase)
::
::  +pre-asert-activation: inverse of +post-asert-activation, for readability at
::  call sites that branch on the legacy / activated split.
++  pre-asert-activation
  |=  [height=@ asert-phase=@]
  ^-  ?
  (lth height asert-phase)
::
::  $page: page with v1 coinbase-split
++  page
  =<  form
  |%
  +$  form
    $+  page
    $:  version=%1
        digest=block-id
        pow=$+(pow (unit pow-artifact))
        parent=block-id
        tx-ids=(z-set tx-id)
        coinbase=coinbase-split
        timestamp=@
        epoch-counter=@ud
        target=bignum:bn
        accumulated-work=bignum:bn
        height=page-number
        msg=page-msg
    ==
  ::
  ::  `block-work` is the caller-supplied heaviness this block contributes.
  ::  It is NOT derived from `target-bn` here: from AI activation on, every
  ::  block contributes the same amount whichever puzzle produced it, so only a
  ::  caller holding the activation height can compute it. Deriving it here
  ::  would build candidates whose stored accumulated-work disagrees with what
  ::  +block-compute-work checks at validation.
  ++  new-candidate
    |=  $:  par=$^(page:v0 form)
            now=@da
            target-bn=bignum:bn
            =shares
            asert-phase=@
            block-work=bignum:bn
        ==
    ^-  form
    ::  extract common fields from either v0 or v1 parent
    =/  [par-accumulated-work=bignum:bn par-digest=hash par-epoch-counter=@ par-height=@]
      ?^  -.par
        [accumulated-work.par digest.par epoch-counter.par height.par]
      [accumulated-work.par digest.par epoch-counter.par height.par]
    =/  accumulated-work
      %-  chunk:bn
      %+  add  (merge:bn block-work)
      (merge:bn par-accumulated-work)
    =/  epoch-counter=@
      ?:  =(+(par-epoch-counter) blocks-per-epoch:v0)  0
      +(par-epoch-counter)
    =/  height=@  +(par-height)
    =/  emission=coins  (emission-calc:coinbase:v0 height)
    ::  Pre-activation: 100% of emission to the miner per ++new:coinbase-split.
    ::  Post-activation: 80% miner / 20% fund (014-aletheia). Fees are zero
    ::  at candidate construction; the miner module re-runs the builder
    ::  with the live fee total each time the mempool changes.
    =/  cb=coinbase-split
      ?:  (pre-asert-activation height asert-phase)
        (new:coinbase-split emission shares)
      (new-with-fund-share:coinbase-split emission 0 shares)
    %*  .  *form
      height            height
      parent            par-digest
      timestamp         (time-in-secs:page:v0 now)
      epoch-counter     epoch-counter
      target            target-bn
      accumulated-work  accumulated-work
      coinbase          cb
    ==
  ::
  ++  to-local-page
    |=  pag=form
    ^-  local-page
    pag(pow (bind pow.pag |=(p=pow-artifact (jam p))))
  ::
  ++  hashable-block-commitment
    |=  =form
    ^-  hashable:tip5
    :*  hash+parent.form
        hash+(hash-hashable:tip5 (hashable-tx-ids tx-ids.form))
        hash+(hash:coinbase-split coinbase.form)
        leaf+timestamp.form
        leaf+epoch-counter.form
        leaf+target.form
        leaf+accumulated-work.form
        leaf+height.form
        leaf+msg.form
    ==
  ::
  ++  hashable-tx-ids
    |=  tx-ids=(z-set tx-id)
    ^-  hashable:tip5
    ?@  tx-ids  leaf+tx-ids
    :+  hash+n.tx-ids
      $(tx-ids l.tx-ids)
    $(tx-ids r.tx-ids)
  ::
  ++  hashable-digest
    |=  pag=form
    ^-  hashable:tip5
    :-  ?~  pow.pag  leaf+~
        ?:  ?=([%ai-pow *] u.pow.pag)
          ?:  (ai-pow-artifact-resource-ok u.pow.pag)
            [leaf+%ai-pow hash+(hash-belts-list:tip5 (rip 5 (jam u.pow.pag)))]
          [leaf+%ai-pow leaf+0]
        =/  prf=(unit form:proof)  ((soft form:proof) u.pow.pag)
        ?~  prf
          [leaf+~ leaf+0]
        [leaf+~ hash+(hash-proof-for-block:v0 u.prf)]
    (hashable-block-commitment pag)
  ::
  ++  block-commitment
    |=  =form
    (hash-hashable:tip5 (hashable-block-commitment form))
  ::
  ++  compute-digest
    |=  pag=form
    ^-  block-id
    %-  hash-hashable:tip5
    (hashable-digest pag)
  ::
  ++  check-digest
    |=  pag=form
    ^-  ?
    ?&  (based:block-id digest.pag)
        =(digest.pag (compute-digest pag))
    ==
  ::
  ++  compute-size-without-txs
    |=  pag=form
    ^-  size
    ::  Size the jam of the page WITHOUT the digest or the powork body.
    ::  Non-AI proof bodies reserve the legacy fixed bound; AI artifacts are
    ::  charged by their actual jam size after cheap top-level resource checks.
    =/  pow-size=size
      ?~  pow.pag
        max-size:proof:v0
      ?:  ?=([%ai-pow *] u.pow.pag)
        (ai-pow-artifact-size u.pow.pag)
      max-size:proof:v0
    ;:  add
        max-size:block-id:v0
        pow-size
        (compute-size-jam `*`+>+.pag)
    ==
  --
::
::  $local-page: v1 page with jammed pow for storage
++  local-page
  =<  form
  |%
  +$  form
    $+  local-page-v1
    $:  version=%1
        digest=block-id
        pow=$+(pow (unit @))
        parent=block-id
        tx-ids=(z-set tx-id)
        coinbase=coinbase-split
        timestamp=@
        epoch-counter=@ud
        target=bignum:bn
        accumulated-work=bignum:bn
        height=page-number
        msg=page-msg
    ==
  ::
  ++  to-page
    |=  lp=form
    ^-  page
    lp(pow (biff pow.lp |=(j=@ ((soft pow-artifact) (cue j)))))
  ::
  ++  to-page-no-pow
    |=  lp=form
    ^-  page
    lp(pow ~)
  --
++  timelock-range  timelock-range:v0
++  size  size:v0
::  aserti3-2d difficulty adjustment parameters — one named type per
::  puzzle. Same field shape; each carries its own default-bunt so the
::  parent blockchain-constants picks them up automatically via the
::  `=name` shorthand on field declarations.
::    .phase: activation height. at or after, target is computed
::       per-block via aserti3-2d instead of epoch retarget.
::    .anchor-height / .anchor-target-atom: the fixed (height, target)
::       used as the aserti3-2d reference. The anchor block's
::       median-of-11 timestamp is not a constant here: it's derived at
::       compute-target time by walking .blocks back from the
::       parent-digest of the SAME puzzle type to the puzzle's anchor
::       and reading .min-timestamps.
::    .ideal-block-time: post-activation interblock time target (sec).
::    .half-life: real-time seconds of drift to halve or double.
::    rbits is hardcoded to 16 in lib/asert.hoon.
::
::  ZK puzzle ASERT, pre-AI-activation regime. 150s ideal ⇒ 2.5 min
::  average per ZK block. This is the current (single-puzzle) mainnet
::  cadence and stays in force for blocks in [65500, ai-pow-activation).
::  anchor-target = 2^291; half-life = 12 hours.
+$  zk-asert
  $+  zk-asert
  $~  :*  phase=65.500
          anchor-height=65.499
          anchor-target-atom=^~((bex 291))
          ideal-block-time=150
          half-life=^~((mul 12 ^~((mul 60 60))))
          ::  Phase-2 of 014-aletheia: hardcoded median-of-11 at the
          ::  canonical mainnet anchor block (height 65,499). Replaces
          ::  the phase-1 runtime walk through .blocks/.min-timestamps.
          anchor-min-timestamp=9.223.372.093.639.027.842
      ==
  $:  phase=@
      anchor-height=@
      anchor-target-atom=@
      ideal-block-time=@
      half-life=@
      anchor-min-timestamp=@
  ==
::
:::  ZK puzzle ASERT, post-AI-activation regime. A 214s target interval gives
:::  ZK about 70% of blocks when paired with AI's 500s target interval. The
:::  nearest whole-second ZK interval to 1,500 / 7 preserves the 150s combined
:::  cadence within one tenth of a second. The computation re-anchors at height
:::  (ai-pow-activation-height - 1).
+$  zk-asert-post-ai
  $+  zk-asert-post-ai
  $~  :*  phase=126.000
          anchor-height=125.999
          ::  Preserve the calibrated ZK work rate at the 214s interval.
          anchor-target-atom=^~((div (mul 375 (bex 291)) 214))
          ::  214s ideal ⇒ ZK wins about 70% of blocks (paired with AI's 500s).
          ideal-block-time=214
          half-life=^~((mul 12 ^~((mul 60 60))))
          ::  Recovered from the activation predecessor's validated branch
          ::  through the shared puzzle-keyed ASERT anchor cache.
          anchor-min-timestamp=0
      ==
  $:  phase=@
      anchor-height=@
      anchor-target-atom=@
      ideal-block-time=@
      half-life=@
      anchor-min-timestamp=@
  ==
::
::  AI puzzle ASERT (matmul). Its schedule pins at the predecessor of the
::  activation-height block, like every other ASERT re-pin. The first accepted
::  AI block therefore uses virtual height 1 against that shared branch anchor.
+$  ai-asert
  $+  ai-asert
  $~  :*  phase=126.000
          anchor-height=125.999
          ::  Sets the AI puzzle's LAUNCH BLOCK INTERVAL and its launch
          ::  fork-choice weight: a post-activation block's heaviness is the
          ::  expected work at its own target, so 2^256/anchor below is also
          ::  the anchor block's weight in MAC-equivalents.
          ::
          ::  An %ai-pow target prices one MAC-equivalent of matmul, so
          ::    expected-MAC-equivalents-per-block == 2^256 / anchor
          ::  and the launch cadence is that over the network's real MAC rate.
          ::  bex 192 is 2^64 MAC-equivalents per block: ~3.7e16 MAC/s at the
          ::  500s ideal, about a hundred consumer GPUs at the 200-400 TeraMAC/s
          ::  a 4090/5090 does in Pearl pools.
          ::
          ::  Erring HARD is the safe direction. Too hard costs a slow AI ramp
          ::  that ASERT heals at one doubling per half-life of ELAPSED time.
          ::  Too easy mints blocks at the wrong rate, and ASERT only heals that
          ::  at ideal/half-life doublings per ACCEPTED AI block (~86 blocks
          ::  each).
          anchor-target-atom=^~((bex 192))
          ::  500s ideal ⇒ AI wins about 30% of blocks (paired with ZK's 214s).
          ideal-block-time=500
          half-life=^~((mul 12 ^~((mul 60 60))))
          ::  Recovered from the activation predecessor's median timestamp
          ::  through the puzzle-keyed ASERT anchor cache.
          anchor-min-timestamp=0
      ==
  $:  phase=@
      anchor-height=@
      anchor-target-atom=@
      ideal-block-time=@
      half-life=@
      anchor-min-timestamp=@
  ==
::
+$  blockchain-constants
  $+  blockchain-constants
  $~  :*  ::  activation heights
          v1-phase=39.000
          bythos-phase=54.000
          ::  note data field constraints
          ::    max-size: maximum number of leaves in the data field noun
          ::    min-fee:  minimum fee (in nicks)
          data=[max-size=2.048 min-fee=256]
          ::  post-bythos base fee per word for witness and note-data storage
          base-fee=(bex 14)
          ::  divisor for input fees (inputs cost 1/divisor of outputs)
          input-fee-divisor=4
          *blockchain-constants:v0
          ::  ZK ASERT regime 1 (pre-AI-activation, 150s ideal).
          ::  Defaults (including phase-2 hardcoded anchor-min-timestamp)
          ::  come from `+$ zk-asert`'s own $~ clause.
          *zk-asert
          ::  ZK ASERT regime 2 (post-AI-activation, 214s ideal).
          ::  Active at and after ai-pow-activation-height.
          *zk-asert-post-ai
          ::  AI PoW activation threshold. At/after this height, %ai-pow
          ::  blocks are verified via the recursive-certificate jet
          ::  (%ai-pow-verify) and admitted like %pow blocks.
          ai-pow-activation-height=126.000
          ::  AI ASERT defaults come from `+$ ai-asert`'s own $~ clause.
          *ai-asert
      ==
  $:  v1-phase=@
      bythos-phase=@
      data=[max-size=@ min-fee=@]
      base-fee=@
      input-fee-divisor=@
      blockchain-constants:v0
      =zk-asert
      =zk-asert-post-ai
      ::  AI PoW puzzle (cf hoon/apps/dumbnet/lib/types.hoon::pow-variant
      ::  for the wire side). At/after this height, %ai-pow blocks are
      ::  verified via the recursive-certificate jet.
      ai-pow-activation-height=@
      =ai-asert
  ==
:: $nname
++  nname
  =<  form
  =+  nname:v0
  |%
  +$  form  $|(^form |=(* %&))
  ++  new-v1
    |=  [lock=hash =source]
    ^-  form
    [(first lock) (last source) ~]
  ::
  ++  first
    |=  lock=hash
    ^-  hash
    (hash-hashable:tip5 [leaf+& hash+lock])
  ::
  ++  last
    |=  =source
    ^-  hash
    %-  hash-hashable:tip5
    :*  leaf+&
        (hashable:^source source)
        leaf+~
    ==
  --
::
::  $nnote: a nockchain note (v0 or v1)
++  nnote
  =<  form
  |%
  +$  form  $^(nnote:v0 nnote-1)
  ++  based
    |=  =form
    ?^  -.form  (based:nnote:v0 form)
    (based:nnote-1 form)
  ++  hash
    |=  =form
    ?^  -.form  (hash:nnote:v0 form)
    (hash:nnote-1 form)
  ++  hashable
    |=  =form
    ?^  -.form  (hashable:nnote:v0 form)
    (hashable:nnote-1 form)
  --
::
:: $nnote. A Nockchain note. A UTXO. (Version 1)
++  nnote-1
  =<  form
  |%
  +$  form
    $:
      version=%1
      origin-page=page-number
      name=nname
      =note-data
      assets=coins
    ==
  ++  based
    |=  =form
    ?&  (based:nname name.form)
        (based:note-data note-data.form)
        (^based assets.form)
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    :*  leaf+version.form
        leaf+origin-page.form
        hash+(hash:nname name.form)
        hash+(hash:note-data note-data.form)
        leaf+assets.form
    ==
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ++  lock-hash
    |=  =form
    -.name.form
  ++  source-hash
    |=  =form
    +<.name.form
  --  :: nnote
::
::  $note-data: data associated with a note
++  note-data
  =<  form
  |%
  +$  form  (z-map @tas *)
  ++  based
    |=  =form
    ^-  ?
    %-  ~(rep z-by form)
    |=  [[k=@tas v=*] a=?]
    ?&(a (^based k) (based-noun v))
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
      ?@  form  leaf+~
      :+  [leaf+p.n.form (hashable-noun q.n.form)]
        $(form l.form)
      $(form r.form)
    ::
    ++  hashable-noun
      |=  n=*
      ?^  n  [$(n -.n) $(n +.n)]
      leaf+n
    --  ::  $hashable:note-data
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --  ::  $note-data
::
::  $seed: carrier of value from input to output (v1)
++  seed
  =<  form
  |%
  +$  form
    $:  ::  if non-null, enforces that output note must have precisely this source
        output-source=(unit source)
        ::  merkle root of lock script
        lock-root=^hash
        ::  data to store with note
        =note-data
        ::  asset quantity
        gift=coins
        ::  check that parent hash of every seed is the hash of the parent note
        parent-hash=^hash
    ==
  ::
  ++  new
    |=  $:  output-source=(unit source)
            =lock
            gift=coins
            parent-hash=^hash
        ==
    %*  .  *form
      output-source  output-source
      lock-root  (hash:^lock lock)
      gift  gift
      parent-hash  parent-hash
    ==
  ::
  ++  based
    |=  =form
    ^-  ?
    =/  based-output-source
      ?~  output-source.form  %&
      (based:^hash p.u.output-source.form)
    ?&  based-output-source
        (based:^hash lock-root.form)
        ::  note-data values are hashed into the seed (and thus the tx id), so
        ::  every value must be a valid field leaf or the id hash would assert.
        ::  Reject deterministically here rather than crash during hashing.
        (based:note-data note-data.form)
        (^based gift.form)
        (based:^hash parent-hash.form)
    ==
  ::
  ++  hashable
    |=  sed=form
    ^-  hashable:tip5
    :^    hash+lock-root.sed
        hash+(hash:note-data note-data.sed)
      leaf+gift.sed
    hash+parent-hash.sed
  ::
  ++  sig-hashable
    |=  sed=form
    ^-  hashable:tip5
    :*  (hashable-unit:source output-source.sed)
        hash+lock-root.sed
        hash+(hash:note-data note-data.sed)
        leaf+gift.sed
        hash+parent-hash.sed
    ==
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --  ::  seed
::
::  $seeds: Collection of seeds used in a $spend
++  seeds
  =<  form
  |%
  +$  form  (z-set seed)
  ::
  ++  new
    |=  seds=(list seed)
    ^-  form
    (~(gas z-in *form) seds)
  ::
  ++  based
    |=  =form
    ^-  ?
    %-  ~(rep z-in form)
    |=  [s=seed a=?]
    ?&(a (based:seed s))
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    ?@  form  leaf+~
    :+  (hashable:seed n.form)
      $(form l.form)
    $(form r.form)
  ::
  ++  sig-hashable
    |=  =form
    ^-  hashable:tip5
    ?@  form  leaf+form
    :+  (sig-hashable:seed n.form)
      $(form l.form)
    $(form r.form)
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --  ::  seeds
::
::  $spend: Spend a note into v1 notes
++  spend
  =<  form
  |%
  +$  form  $+(spend-v1 $%([%0 spend-0] [%1 spend-1]))
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    ?-  -.form
      %0  [leaf+%0 (hashable:spend-0 +.form)]
      %1  [leaf+%1 (hashable:spend-1 +.form)]
    ==
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ++  sig-hash
    |=  =form
    ^-  ^hash
    ?-  -.form
      %0  (sig-hash:spend-0 +.form)
      %1  (sig-hash:spend-1 +.form)
    ==
  ++  validate-without-signatures
    |=  =form
    ^-  ?
    ?-  -.form
      %0  (validate-basic:spend-0 +.form)
      %1  (validate-basic:spend-1 +.form)
    ==
  ::
  ++  validate-with-parent-note
    |=  [=form parent=nnote]
    ^-  ?
    ?&  (validate-without-signatures form)
        (check-gifts-and-fee form parent)
    ==
  ::
  ++  check-gifts-and-fee
    |=  [=form parent=nnote]
    ^-  ?
    =/  gifts-and-fee=coins
      %+  add  fee.form
      %+  roll  ~(tap z-in seeds.form)
      |=  [=seed acc=coins]
      (add acc gift.seed)
    =(gifts-and-fee assets.parent)
  --
::
++  shares
  =<  form
  |%
  +$  form  $+(shares (z-map hash @))
  ::
  ++  validate
    |=  =form
    ?&  (lte ~(wyt z-by form) max-coinbase-split:v0)
    ::
        %+  levy  ~(tap z-by form)
        |=  [h=hash s=@]
        !=(s 0)
    ==
  --
::
::  $coinbase-split: v1 coinbase split using lock hashes
++  coinbase-split
  =<  form
  |%
  +$  form  (z-map ^hash coins)
  ::
  ++  new
    |=  [assets=coins =shares]
    ^-  form
    ?:  =(0 assets)
      *form
    =/  hashes=(list ^hash)  ~(tap z-in ~(key z-by shares))
    ?:  =(1 (lent hashes))
      ::  if only one lock hash, give all assets to it
      (~(put z-by *form) (snag 0 hashes) assets)
    ::
    =/  split=(list [h=^hash share=@ =coins])
      %+  turn  ~(tap z-by shares)
      |=([h=^hash s=@] [h s 0])
    ::
    =|  recursion-depth=@
    =/  remaining-coins=coins  assets
    =/  total-shares=@
      %+  roll  split
      |=  [[h=^hash share=@ =coins] sum=@]
      (add share sum)
    |-
    ?:  =(0 remaining-coins)
      (~(gas z-by *form) (turn split |=([h=^hash s=@ c=coins] [h c])))
    ?:  (gth recursion-depth 2)
      ::  if any coins left after 2 rounds, give to first hash
      =/  final-split=(list [^hash coins])
        (turn split |=([h=^hash s=@ c=coins] [h c]))
      =/  first=[h=^hash c=coins]  (snag 0 final-split)
      =.  c.first  (add c.first remaining-coins)
      =.  final-split  [first (slag 1 final-split)]
      (~(gas z-by *form) final-split)
    ::  distribute proportionally
    =/  new-split=(list [h=^hash share=@ total=coins this=coins])
      %+  turn  split
      |=  [h=^hash share=@ current-coins=coins]
      =/  coins-for-share=coins
        (div (mul share remaining-coins) total-shares)
      [h share (add current-coins coins-for-share) coins-for-share]
    ::  calculate distributed amount
    =/  distributed=coins
      %+  roll  new-split
      |=  [[h=^hash s=@ c=coins this=coins] sum=coins]
      (add this sum)
    ?:  =(0 distributed)
      ::  no coins distributed, give remainder to first
      =/  final-split=(list [^hash coins])
        (turn new-split |=([h=^hash s=@ t=coins d=coins] [h t]))
      =/  first=[h=^hash c=coins]  (snag 0 final-split)
      =.  c.first  (add c.first remaining-coins)
      =.  final-split  [first (slag 1 final-split)]
      (~(gas z-by *form) final-split)
    =/  still-remaining=@  (sub remaining-coins distributed)
    %=  $
      split            (turn new-split |=([h=^hash s=@ t=coins d=coins] [h s t]))
      remaining-coins  still-remaining
      recursion-depth  +(recursion-depth)
    ==
  ::
  ::  +based: parser-level shape check for v1 coinbase-split.
  ::    Allows up to `max-coinbase-split:v0 + 1` entries — the +1 is
  ::    the post-asert-activation fund slot (014-aletheia). Pre-activation v1
  ::    builders only emit one entry per `shares` key (capped at
  ::    `max-coinbase-split` by ++validate:shares), so honest
  ::    pre-asert-activation blocks never reach the relaxed bound.
  ::
  ::    NOTE: this parser is height-blind by design. The consensus-layer
  ::    rule that pre-activation v1 blocks cap at `max-coinbase-split`
  ::    (no fund slot before activation) is enforced in
  ::    +validate-page-with-txs in apps/dumbnet/lib/consensus.hoon
  ::    via the %coinbase-split-pre-activation-too-many reason.
  ++  based
    |=  =form
    ?.  (lte ~(wyt z-by form) +(max-coinbase-split:v0))
      %|
    %+  levy  ~(tap z-by form)
    |=  [h=^hash =coins]
    ?&  !=(0 coins)
        (^based coins)
        (based:^hash h)
    ==
  ::
  ::  +new-with-fund-share: post-asert-activation 80/20 coinbase-split builder.
  ::    Splits a block's coinbase between the protocol fund and the miner-side
  ::    recipients:
  ::      fund        = floor(emission / 5)               :: 20% of subsidy
  ::      miner-pool  = (emission - fund) + fees          :: 80% + all fees
  ::    The miner-pool is distributed across `shares` via the same
  ::    proportional-allocation arm as ++new (per-block atom remainders
  ::    accrue to the first share key in z-map order, preserving the
  ::    legacy single-miner behaviour and supporting up-to-2 partner
  ::    splits). The fund is added as one additional output keyed by
  ::    +protocol-fund-address.
  ::    `shares` must NOT include +protocol-fund-address.
  ::    Fees are computed from the subsidy alone — folding fees into the
  ::    fund slot would be rejected by +check-fund-split.
  ++  new-with-fund-share
    |=  [emission=coins fees=coins =shares]
    ^-  form
    ?<  (~(has z-by shares) protocol-fund-address)
    =/  fund-coins=coins   (div emission 5)
    =/  miner-pool=coins   (add fees (sub emission fund-coins))
    =/  miner-split=form   (new miner-pool shares)
    ?:  =(0 fund-coins)
      miner-split
    (~(put z-by miner-split) protocol-fund-address fund-coins)
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    ?@  form  leaf+form
    :+  [hash+p.n.form leaf+q.n.form]
      $(form l.form)
    $(form r.form)
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --
::  $spend-0: Spend a v0 note into v1 notes
++  spend-0
  =<  form
  |%
  +$  form
    $+  spend-0
    $:  signature=signature:v0
        =seeds
        fee=coins
    ==
  ++  new
    |=  [=seeds fees=coins]
    %*  .  *form
      seeds  seeds
      fee  fees
    ==
  ::  sign with v0 schnorr, identical hash as v0 spends
  ++  sign
    |=  [sen=form sk=schnorr-seckey]
    ^+  sen
    %=  sen
      signature  (sign:signature:v0 signature.sen sk (sig-hash sen))
    ==
  ::
  ::  batch verification helpers
  ++  signatures
    |=  sen=form
    ^-  (list [schnorr-pubkey ^hash schnorr-signature])
    %+  turn  ~(tap z-by signature.sen)
    |=  [pk=schnorr-pubkey sg=schnorr-signature]
    :*  pk
        (sig-hash sen)
        sg
    ==
  ++  verify
    |=  [sen=form parent-note=nnote:v0]
    ^-  ?
    ?&  (verify-without-signatures sen parent-note)
        (verify-signatures sen)
    ==
  ++  verify-signatures
    |=  sen=form
    ^-  ?
    (batch-verify:affine:belt-schnorr:cheetah (signatures sen))
  ++  verify-without-signatures
    |=  [sen=form parent-note=nnote:v0]
    ^-  ?
    =/  parent-hash=hash  (hash:nnote:v0 parent-note)
    ::  parent-hash commit
    ?.  (~(all z-in seeds.sen) |=(sed=seed =(parent-hash.sed parent-hash)))
      %.n
    ::  m-of-n against parent lock
    =/  have-pks=(z-set schnorr-pubkey)  ~(key z-by signature.sen)
    ?:  (lth ~(wyt z-in have-pks) m.sig.parent-note)
      ::  Even if the # of have-pks is less than m, accept the
      ::  v0 note if # of pubkeys in sig is equal to the number
      ::  of signatures provided and the pubkeys provided with
      ::  the signature are equal to the set of required pubkeys.
      ::  This does not guarentee that the note can be spent: the
      ::  signatures might be invalid.
      =(pubkeys.sig.parent-note have-pks)
    ?.  =((~(int z-in pubkeys.sig.parent-note) have-pks) have-pks)
      %.n
    %.y
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    [(hashable:signature:v0 signature.form) (hashable:seeds seeds.form) leaf+fee.form]
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ++  based  based:spend:v0
  ++  sig-hash
    |=  =form
    ^-  ^hash
    %-  hash-hashable:tip5
    [(sig-hashable:seeds seeds.form) leaf+fee.form]
  ::
  ++  validate-basic
    |=  =form
    ^-  ?
    ?&  (based:seeds seeds.form)
        (^based fee.form)
        ?.  =(seeds.form *seeds)  %.y  %.n  :: must have at least one seed
    ==
  --
::
::  $spend-1: Spend a v1 note
++  spend-1
  =<  form
  |%
  +$  form
    $+  spend-1
    $:  =witness
        =seeds
        fee=coins
    ==
  ::
  ++  new
    |=  [=seeds fee=coins]
    %*  .  *form
      seeds  seeds
      fee  fee
    ==
  ::
  ++  signatures
    |=  sen=form
    ^-  (list [schnorr-pubkey ^hash schnorr-signature])
    (signatures:pkh-signature pkh.witness.sen (sig-hash sen))
  ::
  ::  +sign: add a single signature to the witness
  ++  sign
    |=  [sen=form sk=schnorr-seckey]
    ^+  sen
    %=  sen
      witness  (sign:witness witness.sen sk (sig-hash sen))
    ==
  ::
  ::  +verify: verify the witness and each seed has correct parent-hash
  ++  verify
    |=  [sen=form parent-note=nnote]
    ^-  ?
    ?&
    ::  check without signatures
      (verify-without-signatures sen parent-note)
    ::  check signatures
      (verify-signatures sen)
    ::  check hashes
      (verify-hashes sen)
    ==
  ::
  ++  verify-signatures
    |=  sen=form
    ^-  ?
    (batch-verify:affine:belt-schnorr:cheetah (signatures sen))
  ::
  ::  +verify-hashes: verify hash locks in witness
  ++  verify-hashes
    |=  sen=form
    ^-  ?
    %+  levy  ~(tap z-by hax.witness.sen)
    |=  [h=^hash pre=*]
    =(h (hash-noun:hax pre))
  ::
  ::  +verify-parent-hashes: bind every seed to the input note
  ++  verify-parent-hashes
    |=  [sen=form parent-note=nnote]
    ^-  ?
    ?>  ?=(@ -.parent-note)
    =/  parent-hash=hash  (hash:nnote parent-note)
    (~(all z-in seeds.sen) |=(sed=seed =(parent-hash.sed parent-hash)))
  ::
  ::  +verify-without-signatures: verify without checking signatures
  ++  verify-without-signatures
    |=  [sen=form parent-note=nnote]
    ^-  ?
    ?.  (verify-parent-hashes sen parent-note)
      %.n
    ?>  ?=(@ -.parent-note)
    ::  check that witness is valid
    ?.  (based:witness witness.sen)
      %.n
    ::  check that lock-merkle-proof is valid
    =/  lock-hash=hash  (lock-hash:nnote-1 parent-note)
    (check:lock-merkle-proof lmp.witness.sen lock-hash)
  ::
  ::  +sig-hash: the hash used for signing and verifying
  ++  sig-hash
    |=  sen=form
    ^-  ^hash
    %-  hash-hashable:tip5
    [(sig-hashable:seeds seeds.sen) leaf+fee.sen]
  ::
  ++  based
    |=  sen=form
    ?&  (based:witness witness.sen)
        (based:seeds seeds.sen)
        (^based fee.sen)
    ==
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ++  hashable
    |=  sen=form
    ^-  hashable:tip5
    [(hashable:witness witness.sen) (hashable:seeds seeds.sen) leaf+fee.sen]
  ::
  ++  validate-basic
    |=  =form
    ^-  ?
    ?&  (based:witness witness.form)
        (based:seeds seeds.form)
        (^based fee.form)
        ?.  =(seeds.form *seeds)  %.y  %.n  :: must have at least one seed
    ==
  ::
  --  ::  spend
::
::  $spends: associate spends with their input note names
++  spends
  =<  form
  |%
  +$  form  (z-map nname spend)
  ++  based
    |=  =form
    ^-  ?
    %-  ~(rep z-by form)
    |=  [[nam=nname sp=spend] ok=?]
    ?&  ok
        (based:nname nam)
        ?-    -.sp
            %0
          ?&  (based:signature:v0 signature.+.sp)
              (based:seeds seeds.+.sp)
              (^based fee.+.sp)
          ==
            %1
          ?&  (based:witness witness.+.sp)
              (based:seeds seeds.+.sp)
              (^based fee.+.sp)
          ==
        ==
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |-
    ?@  form  leaf+form
    :+  [(hashable:nname p.n.form) (hashable:spend q.n.form)]
      $(form l.form)
    $(form r.form)
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ::  merge note-data across all seeds by lock-root (same as build-outputs)
  ++  note-data-by-lock-root
    |=  sps=form
    ^-  (z-mip ^hash @tas *)
    =/  all-seeds=(list seed)
      %-  zing
      %+  turn  ~(tap z-by sps)
      |=  [nam=nname sp=spend]
      ?-  -.sp
        %0  ~(tap z-in seeds.+.sp)
        %1  ~(tap z-in seeds.+.sp)
      ==
    =/  by-lock-root=(z-mip ^hash @tas *)
      %+  roll  all-seeds
      |=  [sed=seed acc=(z-mip ^hash @tas *)]
      =/  key=hash  lock-root.sed
      =/  existing=(unit (z-map @tas *))
        (~(get z-by acc) key)
      ?~  existing
        (~(put z-by acc) key note-data.sed)
      =/  merged=(z-map @tas *)
        (~(uni z-by u.existing) note-data.sed)
      (~(put z-by acc) key merged)
    by-lock-root
  ::
  ++  note-data-exceeds-max
    |=  [sps=form max=@]
    ^-  ?
    %+  lien  ~(tap z-by (note-data-by-lock-root sps))
    |=  [key=hash note-data=(z-map @tas *)]
    =/  data-size=@
      %-  num-of-leaves:shape
      %-  ~(rep z-by note-data)
      |=  [[k=@tas v=*] tree=*]
      [k v tree]
    (gth data-size max)
  ::
  ++  validate-with-context
    |=  $:  balance=(h-map nname nnote)
            sps=form
            page-num=page-number
            max-size=@
            bythos-phase=page-number
            ::  first page whose %1 spends bind seeds to their input note
            parent-hash-phase=page-number
            fund-minimum=(unit page-number)
        ==
    ^-  (reason ~)
    ?:  (note-data-exceeds-max sps max-size)
      [%.n %v1-note-data-exceeds-max-size]
    %+  roll  ~(tap z-by sps)
    |=  [[nam=nname sp=spend] acc=(reason ~)]
    ?.  ?=(%.y -.acc)  acc
    =/  mnote=(unit nnote)  (~(get h-by balance) nam)
    ?~  mnote  [%.n %v1-input-missing]
    =/  note=nnote  u.mnote
    ?-    -.sp
      ::
        %0
      ::  v0 note must back a %0 spend
      ?:  ?=(@ -.note)  [%.n %v1-spend-version-mismatch]
      =/  verified=?  (verify:spend-0 +.sp note)
      ?.  verified
        [%.n %v1-spend-0-verify-failed]
      ?.  (check-gifts-and-fee:spend sp note)
        [%.n %v1-spend-0-gifts-failed]
      [%.y ~]
      ::
        %1
      ::  v1 note must back a %1 spend
      ?:  ?=(^ -.note)  [%.n %v1-spend-version-mismatch]
      ?:  !=(%1 version.note)  [%.n %v1-note-version-mismatch]
      ?.  ?|  (lth page-num parent-hash-phase)
              (verify-parent-hashes:spend-1 +.sp note)
          ==
        [%.n %v1-spend-1-parent-hash-failed]
      =/  ctx=check-context
        :*  page-num
            origin-page.note
            (sig-hash:spend-1 +.sp)
            witness.+.sp
            bythos-phase
            fund-minimum
        ==
      ?.  %+  check:check-context  ctx
          (lock-hash:nnote-1 note)
        [%.n %v1-spend-1-lock-failed]
      ?.  (check-gifts-and-fee:spend sp note)
        [%.n %v1-spend-1-gifts-failed]
      [%.y ~]
    ==
  ::
  ++  valid-stub-axis
    |=  [nam=nname sp=spend]
    ^-  ?
    ?-  -.sp
      %0  %.y
      %1
        ?:  =(-.nam fund-note-firstname)  %.y
        =/  sen=spend-1  +.sp
        =/  proof=lock-merkle-proof  lmp.witness.sen
        ?@  -.proof  %.y
        =+  [sc=* ax=@ mp=*]=proof
        =(1 ax)
    ==
  ++  valid-stub-axes
    |=  sps=form
    ^-  ?
    ?@  sps  %.y
    ?&  (valid-stub-axis n.sps)
        $(sps l.sps)
        $(sps r.sps)
    ==
  ++  validate
    |=  =form
    ^-  ?
    ?:  =(form *^form)  %.n
    ?.  (verify-signatures form)
      ~>  %slog.[1 'spends: validate: Invalid spends. There is a spend with an invalid signature']
      %.n
    %+  levy  ~(tap z-by form)
    |=  [=nname =spend]
    (validate-without-signatures:^spend spend)
  ::
  ++  verify-signatures
    |=  =form
    ^-  ?
    %+  levy  ~(tap z-by form)
    |=  [=nname =spend]
    ?-  -.spend
      %0  (verify-signatures:spend-0 +.spend)
      %1  (verify-signatures:spend-1 +.spend)
    ==
  ::
  ++  roll-fees
    |=  =form
    ^-  coins
    %+  roll  ~(val z-by form)
    |=  [sp=spend acc=coins]
    (add acc fee.+.sp)
  --
::
::  $input: inputs to a v1 transaction
::
::  Note that .note can be a v0 or v1 note,
::  and that witness.spend can be a v0 witness (just signatures)
::  or a v1 witness (a segwit witness), so validity checking must first ensure
::  matching versions between note and witness before checking the witness itself
++  input
  =<  form
  |%
  +$  form  [note=nnote =spend]
  ++  new
    |=  $:  note=nnote
            =seeds
            fee=coins
            sk=schnorr-seckey
        ==
    ^-  form
    :-  note
    ?^  -.note
      :-  %0
      (new:spend-0 seeds fee)
    :-  %1
    (new:spend-1 seeds fee)
  ++  based
    |=  inp=form
    ?&  (based:nnote note.inp)
        ?-    -.spend.inp
            %0
          ?&  (based:signature:v0 signature.+.spend.inp)
              (based:seeds seeds.+.spend.inp)
              (^based fee.+.spend.inp)
          ==
            %1
          ?&  (based:witness witness.+.spend.inp)
              (based:seeds seeds.+.spend.inp)
              (^based fee.+.spend.inp)
          ==
        ==
    ==
  ++  hashable
    |=  inp=form
    ^-  hashable:tip5
    :-  (hashable:nnote note.inp)
    (hashable:spend spend.inp)
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --
::
::  $inputs: map of names to inputs (version 1)
++  inputs
  =<  form
  |%
  +$  form  (z-map nname input)
  ++  new
    =<  from-spends
    |%
    ++  from-spends
      |=  [=spends notes=(z-map nname nnote)]
      ^-  (unit form)
      %-  ~(rep z-by spends)
      |=  [[=nname =spend] i=(unit form)]
      ^-  (unit form)
      ?~  i  ~
      =/  note  (~(get z-by notes) nname)
      ?~  note  ~
      `(~(put z-by u.i) nname [u.note spend])
    --
  ++  based
    |=  =form
    ^-  ?
    %-  ~(rep z-by form)
    |=  [[nam=nname inp=input] ok=?]
    ?&  ok
        (based:nname nam)
        (based:input inp)
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    ?@  form  leaf+form
    :+  [(hashable:nname p.n.form) (hashable:input q.n.form)]
      $(form l.form)
    $(form r.form)
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --
::
++  output
  =<  form
  |%
  +$  form  [note=nnote =seeds]
  ::
  ++  validate
    |=  out=form
    ^-  ?
    ::  extract source from note's name
    ?>  ?=(@ -.note.out)
    =/  source-hash=hash  (source-hash:nnote-1 note.out)
    =/  source-check=?
      %+  levy  ~(tap z-in seeds.out)
      |=  =seed
      ?~  output-source.seed  %.y
      .=   %-  hash-hashable:tip5
           :*  leaf+&
               (hashable:source u.output-source.seed)
               leaf+~
            ==
      source-hash
    =/  assets-check=?
      =/  calc-assets=coins
        %+  roll  ~(tap z-in seeds.out)
        |=  [=seed acc=coins]
        (add gift.seed acc)
      =(calc-assets assets.note.out)
    &(source-check assets-check)
  --
::
::  $raw-tx: version 1 transaction
::
::  Transactions were not initially versioned which was a mistake.
::  Fortunately we can disambiguate carefully.
::  The head of a v0 transaction will be a cell (the tx-id)
::  The head of a v >0 transaction will be the version atom
++  raw-tx
  =<  form
  |%
  +$  form
    $+  raw-tx-v1
    $:  version=%1
        id=tx-id
        =spends
    ==
  ++  new
    |=  sps=spends
    ^-  form
    =/  raw=form
      %*  .  *form
        version  %1
        spends   sps
      ==
    raw(id (compute-id raw))
  ++  compute-id
    |=  raw=form
    ^-  tx-id
    %-  hash-hashable:tip5
    [leaf+%1 (hashable:spends spends.raw)]
  ::
  ++  based
    |=  raw=form
    ^-  ?
    |^
    ?&  (based:hash id.raw)
        (based-spends spends.raw)
    ==
    ::
    ++  based-spends
      |=  sps=spends
      ^-  ?
      %-  ~(rep z-by sps)
      |=  [[nam=nname sp=spend] ok=?]
      ?&  ok
          (based:nname nam)
          (based-spend sp)
      ==
    ::
    ++  based-spend
      |=  sp=spend
      ^-  ?
      ?-  -.sp
        %0
          ?&  (based:signature:v0 signature.+.sp)
              (based:seeds seeds.+.sp)
              (^based fee.+.sp)
          ==
        %1
          ?&  (based:witness witness.+.sp)
              (based:seeds seeds.+.sp)
              (^based fee.+.sp)
          ==
      ==
    --
  ++  valid-stub-axes
    |=  raw=form
    ^-  ?
    (valid-stub-axes:spends spends.raw)
  ::
  ++  validate
    |=  =form
    ^-  ?
    ?&  (based form)
        =(id.form (compute-id form))
        (validate:spends spends.form)
    ==
  ::
  ++  get
    |_  =form
    ::
    ++  id
      ^-  tx-id  id.form
    ::
    ++  size
      ^-  ^size  (compute-size-jam `*`form)
    ++  input-names
      ^-  (z-set nname)
      ~(key z-by spends.form)
    --
--
::
::  $lock-primitive: lock script primitive
++  lock-primitive
  =<  form
  |%
  +$  form
    $+  lock-primitive
    $%  [%pkh pkh]
        [%tim tim]
        [%hax hax]
    ::  it's important that this be the default to break a type loop in the compiler
        [%brn ~]
    ==
  ++  based
    |=  =form
    ?-  -.form
        %tim  (based:tim +.form)
        %hax  (based:hax +.form)
        %pkh  (based:pkh +.form)
        %brn  %&
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    ?-  -.form
        %tim  [leaf+%tim (hashable:tim +.form)]
        %hax  [leaf+%hax (hashable:hax +.form)]
        %pkh  [leaf+%pkh (hashable:pkh +.form)]
        %brn  [leaf+%brn leaf+~]
    ==
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --
::
::  $spend-condition: AND-list of lock-primitives: all must be satisfied to spend
++  spend-condition
  =<  form
  |%
  +$  form
    $+  spend-condition
    (list lock-primitive)
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    ?~  form  leaf+~
    :-  (hashable:lock-primitive i.form)
    $(form t.form)
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ++  based
    |=  =form
    ^-  ?
    (levy form based:lock-primitive)
  --  ::  spend-condition
::
::  $witness: version 1 witness for spend conditions, includes static data
++  witness
  =<  form
  |%
  +$  form
    $:  lmp=lock-merkle-proof
        pkh=pkh-signature
        hax=(z-map ^hash *)
        ::  timelock is dynamic
        tim=~
    ==
  ::
  ++  sign
    |=  [=form sk=schnorr-seckey sig-hash=^hash]
    ^-  ^form
    ::  we must derive the pubkey from the seckey
    =/  pk=schnorr-pubkey
      %-  ch-scal:affine:curve:cheetah
      :*  (t8-to-atom:belt-schnorr:cheetah sk)
          a-gen:curve:cheetah
      ==
    =/  sog=schnorr-signature
      (sign:affine:belt-schnorr:cheetah sk sig-hash)
    %_  form
      pkh  (~(put z-by pkh.form) (hash:schnorr-pubkey pk) [pk sog])
    ==
  ::
  ++  based
    |=  =form
    ^-  ?
    ?&  (based:lock-merkle-proof lmp.form)
        (based:pkh-signature pkh.form)
        ::  hax preimage *values* are hashed into the witness (and thus the tx
        ::  id), so every value's leaves must be valid field atoms or the id
        ::  hash would assert. Validate values, not only keys, so a malformed
        ::  preimage is rejected deterministically instead of crashing hashing.
        %-  ~(rep z-by hax.form)
        |=  [[k=^hash v=*] a=?]
        ?&(a (based:^hash k) (based-noun v))
    ==
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    :*  hash+(hash:lock-merkle-proof lmp.form)
        hash+(hash:pkh-signature pkh.form)
        hash+(hash-hashable:tip5 (hashable-hax hax.form))
        leaf+tim.form
    ==
  ::
  ++  hashable-hax
    |=  m=(z-map ^hash *)
    ^-  hashable:tip5
    ?@  m  leaf+m
    :+  [hash+p.n.m (hashable-noun q.n.m)]
        $(m l.m)
    $(m r.m)
  ::
  ++  hashable-noun
    |=  n=*
    ^-  hashable:tip5
    ?^  n  [$(n -.n) $(n +.n)]
    leaf+n
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  --
::
::  +lock: an OR of all conditions in tree
++  lock
  =<  form
  |%
  +$  form
    $+  lock
    $^  spend-condition
    $%  [%2 v2]
        [%4 v4]
        [%8 v8]
        [%16 v16]
    ==
  +$  v2    [p=spend-condition q=spend-condition]
  +$  v4    [p=v2 q=v2]
  +$  v8    [p=v4 q=v4]
  +$  v16   [p=v8 q=v8]
  ::
  ++  from-list
    |=  scs=(list spend-condition)
    ^-  form
    ?~  scs
      ~|  'error: provided empty list of spend-condition'  !!
    |^
    =/  filler=spend-condition  ~[[%brn ~]]
    =/  len=@  (lent scs)
    ::  check if len is a power of 2
    =/  nearest-power-of-two  (bex (xeb (dec len)))
    ?>  (lte nearest-power-of-two 16)
    =/  padded=(list spend-condition)
      ?:  =(len nearest-power-of-two)
        scs
      (weld scs (reap (sub nearest-power-of-two len) filler))
    (build padded nearest-power-of-two)
  ::
  ++  build
    |=  [leaves=(list spend-condition) size=@]
    ^-  form
    ?~  leaves
      ~|  'error: build called with empty leaves'  !!
    ?:  =(size 1)
      i.leaves
    =/  [half=@ rem=@]  (dvr size 2)
    ?>  =(rem 0)
    =/  left-leaves
      (scag half `(list spend-condition)`leaves)
    =/  right-leaves
      (slag half `(list spend-condition)`leaves)
    =/  left=form
      $(leaves left-leaves, size half)
    =/  right=form
      $(leaves right-leaves, size half)
    ?^  -.left
      ?>  ?=(^ -.right)
      [%2 left right]
    ?+    -.left  ~|('from-list:lock: length of leaves is not a power of 2' !!)
        %2
      ?>  ?=(%2 -.right)
      [%4 +.left +.right]
    ::
        %4
      ?>  ?=(%4 -.right)
      [%8 +.left +.right]
    ::
        %8
      ?>  ?=(%8 -.right)
      [%16 +.left +.right]
    ==
  --
  ::
  ++  hash
    |=  =form
    ^-  ^hash
    (hash-hashable:tip5 (hashable form))
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
    ?^  -.form
      hash+(hash:spend-condition form)
    ?-  -.form
      %2   [leaf+%2 (hashable-v2 +.form)]
      %4   [leaf+%4 (hashable-v4 +.form)]
      %8   [leaf+%8 (hashable-v8 +.form)]
      %16  [leaf+%16 (hashable-v16 +.form)]
    ==
    ::
    ++  hashable-v2
      |=  =v2
      ^-  hashable:tip5
      :-  hash+(hash:spend-condition p.v2)
      hash+(hash:spend-condition q.v2)
    ::
    ++  hashable-v4
      |=  =v4
      ^-  hashable:tip5
      :-  (hashable-v2 p.v4)
      (hashable-v2 q.v4)
    ::
    ++  hashable-v8
      |=  =v8
      ^-  hashable:tip5
      :-  (hashable-v4 p.v8)
      (hashable-v4 q.v8)
    ::
    ++  hashable-v16
      |=  =v16
      ^-  hashable:tip5
      :-  (hashable-v8 p.v16)
      (hashable-v8 q.v16)
    --
  ::
  ++  build-lock-merkle-proof-stub
    |=  [=form leaf-number=@]
    ^-  [=spend-condition axis=@ =merk-proof:merkle]
    |^
    ?>  !=(leaf-number 0)
    ::
    ::  adjust the leaf number by 1 if the lock has a head tag
    =/  hashable-index=@
      ?^  -.form
        leaf-number
      +(leaf-number)
    =/  [axis=@ =merk-proof:merkle]
      (prove-hashable-by-index:merkle (hashable form) hashable-index)
    =/  =spend-condition
      (traverse-lock form)
    [spend-condition axis merk-proof]
    ::
    ++  traverse-lock
      |=  =^form
      ^-  spend-condition
      ?^  -.form
        ?>  =(leaf-number 1)
        form
      ?-  -.form
          %2
        ?:  =(leaf-number 1)  p.form
        ?:  =(leaf-number 2)  q.form
        !!
          %4
        ?:  (lte leaf-number 2)
          $(form 2+p.form, leaf-number leaf-number)
        $(form 2+q.form, leaf-number (sub leaf-number 2))
      ::
          %8
        ?:  (lte leaf-number 4)
          $(form 4+p.form, leaf-number leaf-number)
        $(form 4+q.form, leaf-number (sub leaf-number 4))
      ::
          %16
        ?:  (lte leaf-number 8)
          $(form 8+p.form, leaf-number leaf-number)
        $(form 8+q.form, leaf-number (sub leaf-number 8))
      ==
    --  ::+build-lock-merkle-proof-stub
  ::
  ++  build-lock-merkle-proof-full
    |=  [=form leaf-number=@]
    ^-  [version=%full =spend-condition axis=@ =merk-proof:merkle]
      =/  lmp0=[=spend-condition axis=@ =merk-proof:merkle]
        (build-lock-merkle-proof-stub form leaf-number)
      [%full spend-condition.lmp0 axis.lmp0 merk-proof.lmp0]
  ::
  ++  build-lock-merkle-proof
    |=  [=form leaf-number=@]
    ^-  lock-merkle-proof
    (build-lock-merkle-proof-full form leaf-number)
  ::
  ++  from-sig
    |=  =sig
    ^-  form
    =/  hs=(z-set ^hash)
    %+  roll  ~(tap z-in pubkeys.sig)
    |=  [pk=schnorr-pubkey acc=(z-set ^hash)]
    (~(put z-in acc) (hash:schnorr-pubkey pk))
    [%pkh [m.sig hs]]~
  --
::
::  $lock-merkle-proof: merkle proof for a branch of a lock script
::
::    stub: legacy / incorrect hashable that does not commit to axis and instead
::          commits to the standard library hash (stopgap for determinism)
::    full: corrected hashable that commits to axis as a leaf
++  lock-merkle-proof-stub
  =<  form
  |%
  +$  form  [=spend-condition axis=@ =merk-proof:merkle]
  ++  based
    |=  =form
    ^-  ?
    ?&  (based:spend-condition spend-condition.form)
        (^based axis.form)
        (based:^hash root.merk-proof.form)
        (levy path.merk-proof.form based:^hash)
    ==
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
    :+  hash+(hash:spend-condition spend-condition.form)
      hash+(from-b58:^hash '6mhCSwJQDvbkbiPAUNjetJtVoo1VLtEhmEYoU4hmdGd6ep1F6ayaV4A')
    (hashable-merk-proof merk-proof.form)
    ::
    ++  hashable-merk-proof
      |=  =merk-proof:merkle
      ^-  hashable:tip5
      :-  hash+root.merk-proof
      |-  ^-  hashable:tip5
      ?~  path.merk-proof
        leaf+~
      :-  hash+i.path.merk-proof
      $(path.merk-proof t.path.merk-proof)
    --
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ++  check
    |=  [=form parent-firstname=^hash]
    ^-  ?
    ?~  spend-condition.form  %.n
    ?.  =(1 axis.form)
      ~>  %slog.[0 'stub lmp axis must be 1']
      %.n
    =/  spend-firstname
      (hash-hashable:tip5 [leaf+& hash+root.merk-proof.form])
    ?.  =(spend-firstname parent-firstname)
      ~>  %slog.[0 'spend first name does not match parent note first name']
      %.n
    =/  leaf-hash  (hash:spend-condition spend-condition.form)
    (verify-merk-proof:merkle leaf-hash axis.form merk-proof.form)
  --
++  lock-merkle-proof-full
  =<  form
  |%
  +$  form
    $:  version=%full
        =spend-condition
        axis=@
        =merk-proof:merkle
    ==
  ++  based
    |=  =form
    ^-  ?
    ?&  (based:spend-condition spend-condition.form)
        (^based axis.form)
        (based:^hash root.merk-proof.form)
        (levy path.merk-proof.form based:^hash)
    ==
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
    :*  leaf+version.form
        hash+(hash:spend-condition spend-condition.form)
        leaf+axis.form
        (hashable-merk-proof merk-proof.form)
    ==
    ::
    ++  hashable-merk-proof
      |=  =merk-proof:merkle
      ^-  hashable:tip5
      :-  hash+root.merk-proof
      |-  ^-  hashable:tip5
      ?~  path.merk-proof
        leaf+~
      :-  hash+i.path.merk-proof
      $(path.merk-proof t.path.merk-proof)
    --
  ::
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ::  A full proof selects a whole condition, either the single lock or
  ::  a leaf of a tagged balanced OR tree. Paths run from leaf to root;
  ::  their final sibling must authenticate the arity at that depth.
  ++  authorization-leaf
    |=  [axis=@ path=(list ^hash)]
    ^-  ?
    ?:  =(axis 1)  %.y
    =/  arity=@
      ?:  &((gte axis 6) (lte axis 7))  2
      ?:  &((gte axis 12) (lte axis 15))  4
      ?:  &((gte axis 24) (lte axis 31))  8
      ?:  &((gte axis 48) (lte axis 63))  16
      0
    ?:  =(arity 0)  %.n
    ?~  path  %.n
    =/  tag=^hash
      ?+  arity  !!
        %2   ^~((hash-hashable:tip5 leaf+2))
        %4   ^~((hash-hashable:tip5 leaf+4))
        %8   ^~((hash-hashable:tip5 leaf+8))
        %16  ^~((hash-hashable:tip5 leaf+16))
      ==
    |-  ^-  ?
    ?~  t.path  =(i.path tag)
    $(path t.path)
  ::
  ++  check
    |=  [=form parent-firstname=^hash]
    ^-  ?
    ?~  spend-condition.form  %.n
    =/  spend-firstname
      (hash-hashable:tip5 [leaf+& hash+root.merk-proof.form])
    ?.  =(spend-firstname parent-firstname)
      ~>  %slog.[0 'spend first name does not match parent note first name']
      %.n
    =/  leaf-hash  (hash:spend-condition spend-condition.form)
    ?&  (verify-merk-proof:merkle leaf-hash axis.form merk-proof.form)
        (authorization-leaf axis.form path.merk-proof.form)
    ==
  --
++  lock-merkle-proof
  =<  form
  |%
  +$  form
    $^  [=spend-condition axis=@ =merk-proof:merkle]
    [version=%full =spend-condition axis=@ =merk-proof:merkle]
  ::
  ++  based
    |=  =form
    ^-  ?
    ?:  ?=([%full * * *] form)
      =+  [ver sc ax mp]=form
      =/  =spend-condition  sc
      =/  mp=merk-proof:merkle  mp
      ?&  (based:^spend-condition spend-condition)
          (^based ax)
          (based:^hash root.mp)
          (levy path.mp based:^hash)
      ==
    =+  [sc ax mp]=form
    =/  =spend-condition  sc
    =/  mp=merk-proof:merkle  mp
    ?&  (based:^spend-condition spend-condition)
        (^based ax)
        (based:^hash root.mp)
        (levy path.mp based:^hash)
    ==
  ::
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
    ?:  ?=([%full * * *] form)
      =+  [ver sc ax mp]=form
      =/  =spend-condition  sc
      =/  mp=merk-proof:merkle  mp
      :*  leaf+ver
          hash+(hash:^spend-condition spend-condition)
          leaf+ax
          (hashable-merk-proof mp)
      ==
    =+  [sc ax mp]=form
    =/  =spend-condition  sc
    =/  mp=merk-proof:merkle  mp
    :+  hash+(hash:^spend-condition spend-condition)
      hash+(from-b58:^hash '6mhCSwJQDvbkbiPAUNjetJtVoo1VLtEhmEYoU4hmdGd6ep1F6ayaV4A')
    (hashable-merk-proof mp)
    ::
    ++  hashable-merk-proof
      |=  mp=merk-proof:merkle
      ^-  hashable:tip5
      :-  hash+root.mp
      |-  ^-  hashable:tip5
      ?~  path.mp
        leaf+~
      :-  hash+i.path.mp
      $(path.mp t.path.mp)
    --
  ::
  ++  hash
    |=  =form
    ^-  ^hash
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ++  check
    |=  [=form parent-firstname=^hash]
    ^-  ?
    ?:  ?=([%full * * *] form)
      (check:lock-merkle-proof-full form parent-firstname)
    =+  [sc=* ax=@ mp=*]=form
    =/  =spend-condition  sc
    =/  mp=merk-proof:merkle  mp
    ?~  spend-condition  %.n
    ?.  =(1 ax)
      ~>  %slog.[0 'stub lmp axis must be 1']
      %.n
    =/  spend-firstname
      (hash-hashable:tip5 [leaf+& hash+root.mp])
    ?.  =(spend-firstname parent-firstname)
      ~>  %slog.[0 'spend first name does not match parent note first name']
      %.n
    =/  leaf-hash  (hash:^spend-condition spend-condition)
    (verify-merk-proof:merkle leaf-hash ax mp)
  --
::
::  $pkh: pay to public key hash
++  pkh
  =<  form
  |%
  +$  form  [m=@ h=(z-set ^hash)]
  ++  based
    |=  =form
    ^-  ?
    ?&  (^based m.form)
        %-  ~(all z-in h.form)
        based:^hash
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
    [leaf+m.form (hashable-hashes h.form)]
    ::
    ++  hashable-hashes
      |=  hs=(z-set ^hash)
      ^-  hashable:tip5
      ?@  hs  leaf+hs
      :+  hash+n.hs
        $(hs l.hs)
      $(hs r.hs)
    --
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ++  check
    |=  [=form ctx=check-context]
    ^-  ?
    ?&
    ::  correct number of signatures
      =(m.form ~(wyt z-by pkh.witness.ctx))
    ::  permissible public key hashes
      =(~ (~(dif z-in ~(key z-by pkh.witness.ctx)) h.form))
    ::  hashes match
      %-  ~(rep z-by pkh.witness.ctx)
      |=  [[h=^hash pk=schnorr-pubkey sig=schnorr-signature] a=?]
      ?&  a
          =(h (hash:schnorr-pubkey pk))
      ==
    ::  signatures valid
      %-  batch-verify:affine:belt-schnorr:cheetah
      (signatures:pkh-signature pkh.witness.ctx sig-hash.ctx)
    ==
  ::
  --
::
::  $hax: Hashlock
++  hax
  =<  form
  |%
  +$  form  (z-set ^hash)
  ++  based
    |=  =form
    %-  ~(all z-in form)
    based:^hash
  ++  hashable
    |=  =form
    ?@  form  leaf+~
    :*  hash+n.form
        $(form l.form)
        $(form r.form)
    ==
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ++  hash-noun
    |=  n=*
    ^-  ^hash
    %-  hash-hashable:tip5
    |-  ^-  hashable:tip5
    ?^  n  [$(n -.n) $(n +.n)]
    leaf+n
  ++  check
    |=  [=form ctx=check-context]
    ^-  ?
    %-  ~(all z-in form)
    |=  =^hash
    =/  preimage  (~(get z-by hax.witness.ctx) hash)
    ?~  preimage  %|
    =(hash (hash-noun u.preimage))
  --  :: hax
::
::  $tim: timelock for lockscripts
++  tim
  =<  form
  |%
  +$  form
    $:  rel=[min=(unit page-number) max=(unit page-number)]
        abs=[min=(unit page-number) max=(unit page-number)]
    ==
  ++  based
    |=  =form
    ^-  ?
    ?&  ?~(min.rel.form %& (^based u.min.rel.form))
        ?~(max.rel.form %& (^based u.max.rel.form))
        ?~(min.abs.form %& (^based u.min.abs.form))
        ?~(max.abs.form %& (^based u.max.abs.form))
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    :-  :-  ?~(min.rel.form %leaf^~ [%leaf^~ leaf+u.min.rel.form])
            ?~(max.rel.form %leaf^~ [%leaf^~ leaf+u.max.rel.form])
        :-  ?~(min.abs.form %leaf^~ [%leaf^~ leaf+u.min.abs.form])
            ?~(max.abs.form %leaf^~ [%leaf^~ leaf+u.max.abs.form])
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ++  check
    |=  [=form ctx=check-context]
    ^-  ?
    =/  rmin-ok=?
      ?~  min.rel.form  %.y
      (gte now.ctx (add since.ctx u.min.rel.form))
    =/  rmax-ok=?
      ?~  max.rel.form  %.y
      (lte now.ctx (add since.ctx u.max.rel.form))
    =/  amin-ok=?
      ?~  min.abs.form  %.y
      (gte now.ctx u.min.abs.form)
    =/  amax-ok=?
      ?~  max.abs.form  %.y
      (lte now.ctx u.max.abs.form)
    &(rmin-ok rmax-ok amin-ok amax-ok)
  --
::
::  $pkh-signature: pubkeys and signatures witnessing a spend of a %pkh
++  pkh-signature
  =<  form
  |%
  +$  form  (z-map ^hash [pk=schnorr-pubkey sig=schnorr-signature])
  ++  based
    |=  =form
    ^-  ?
    %-  ~(rep z-by form)
    |=  [[h=^hash val=[pk=schnorr-pubkey sig=schnorr-signature]] a=?]
    ?&  a
        (based:^hash h)
        (based:schnorr-pubkey pk.val)
        (based:schnorr-signature sig.val)
    ==
  ++  hashable
    |=  =form
    ^-  hashable:tip5
    |^
    ?@  form  leaf+form
    :+  [hash+p.n.form (hashable-val q.n.form)]
      $(form l.form)
    $(form r.form)
    ::
    ++  hashable-val
      |=  [pk=schnorr-pubkey sig=schnorr-signature]
      ^-  hashable:tip5
      [hash+(hash:schnorr-pubkey pk) (hashable:schnorr-signature sig)]
    --
  ++  hash
    |=  =form
    %-  hash-hashable:tip5
    (hashable form)
  ::
  ::  all the signatures in a form suitable for batch verification
  ++  signatures
    |=  [=form sig-hash=^hash]
    ^-  (list [schnorr-pubkey ^hash schnorr-signature])
    %-  ~(rep z-by form)
    |=  $:  [* pk=schnorr-pubkey sig=schnorr-signature]
            sigs=(list [schnorr-pubkey ^hash schnorr-signature])
        ==
    ^-  (list [schnorr-pubkey ^hash schnorr-signature])
    :_  sigs
    [pk sig-hash sig]
  --
::
::  $check-context: Context provided for validating locks
::
::    .now: current page height
::    .since: page height of the note
::    .sig-hash: signature to be hashed for a spend
::    .witness: witness to spend conditions
::    .bythos-phase: height at which bythos activates (for full LMP gating)
:::    .fund-minimum: optional configured recovery maturity at spending height
++  check-context
  =<  form
  |%
  +$  form
    $:  now=page-number
        since=page-number
        sig-hash=hash
        =witness
        bythos-phase=page-number
        fund-minimum=(unit page-number)
    ==
  ::
  ++  check
    |=  [=form lock=hash]
    ^-  ?
    ::  Protocol-fund notes (014-aletheia) committed an unsatisfiable lock:
    ::  +make-name:coinbase wrapped +protocol-fund-address (itself the lock-root of a
    ::  3-of-4 multisig) as a single %pkh value, so the literal on-chain lock
    ::  demands a signature from a key whose hash equals a *lock-root* -- which
    ::  no one holds. Every such note shares one first-name (+fund-note-
    ::  firstname); recover spendability by routing it to the true multisig
    ::  check. See /scripts/generate-fund-note-name.hoon.
    ?:  =(lock fund-note-firstname)
      (check-fund-lock protocol-fund-address form)
    =/  bythos-ok=?
      ?:  ?=([%full * * *] lmp.witness.form)
        (gte now.form bythos-phase.form)
      %.y
    =/  sc=spend-condition
      ?:  ?=([%full * * *] lmp.witness.form)
        =+  [ver sc ax mp]=lmp.witness.form
        sc
      =+  [sc ax mp]=lmp.witness.form
      sc
    ?&
    ::  gate full proofs until bythos activation
      bythos-ok
    ::  check the merkle proof for the lock script
      (check:lock-merkle-proof lmp.witness.form lock)
    ::  check each primitive
      %+  levy  sc
      |=  p=lock-primitive
      ^-  ?
      ?-  -.p
        %tim  (check:tim +.p form)
        %hax  (check:hax +.p form)
        %pkh  (check:pkh +.p form)
        %brn  %|
      ==
    ==
  ::
  ++  check-fund-lock
    |=  [target=hash =form]
    ^-  ?
    ?&
      ?~  fund-minimum.form  %.y
      (gte now.form (add since.form u.fund-minimum.form))
      (check-multisig-lock target form)
    ==
  ::
  ::  +check-multisig-lock: spend rule for a note whose committed lock is an
  ::  unsatisfiable %pkh wrapper around a lock-root (the protocol-fund case --
  ::  see +fund-note-firstname). Rather than the note's own (broken) merkle
  ::  root, trust is re-derived from `target`: the spender reveals, via the
  ::  witness LMP's spend-condition field, the real spend-condition whose
  ::  +hash:lock equals `target`. Collision resistance means only the exact
  ::  intended spend-condition passes that bind; we then require its primitives
  ::  (the m-of-n %pkh) to be satisfied by the witness over the spend's
  ::  sig-hash. The merkle proof is deliberately bypassed. Generic over
  ::  `target` so the spend mechanism is testable with non-production keys;
  ::  production passes +protocol-fund-address.
  ++  check-multisig-lock
    |=  [target=hash =form]
    ^-  ?
    =/  sc=spend-condition
      ?:  ?=([%full * * *] lmp.witness.form)
        =+  [ver msc ax mp]=lmp.witness.form
        msc
      =+  [msc ax mp]=lmp.witness.form
      msc
    ?~  sc  %.n
    ?&
    ::  the revealed spend-condition must BE the spend-condition `target` commits
      =(target (hash:lock sc))
    ::  ...and the witness must satisfy it (e.g. 3 of the 4 fund signatures)
      %+  levy  `spend-condition`sc
      |=  p=lock-primitive
      ^-  ?
      ?-  -.p
        %pkh  (check:pkh +.p form)
        %tim  (check:tim +.p form)
        %hax  (check:hax +.p form)
        %brn  %|
      ==
    ==
  ::
  --
::
++  outputs
  =<  form
  |%
  +$  form  (z-set output)
  ::
  ++  validate
    |=  =form
    ^-  ?
    %+  levy  ~(tap z-in form)
    |=  out=output
    (validate:output out)
  --
::
++  tx
  =<  form
  |%
  +$  form  [%1 =raw-tx total-size=size =outputs]
  ::
  ++  validate
    |=  =form
    ^-  ?
    ?&  (validate:raw-tx raw-tx.form)
        (validate:outputs outputs.form)
        =(total-size.form ~(size get form))
    ==
  ::
  ++  new
    |=  [=raw-tx =page-number]
    ^-  form
    |^
      =/  =outputs  (build-outputs raw-tx)
      %*  .  *form
        raw-tx      raw-tx
        total-size  ~(size get:^raw-tx raw-tx)
        outputs     outputs
      ==
    ::
    ++  build-outputs
      |=  =^raw-tx
      ^-  outputs
      =/  spends-list=(list [nname spend])
        ~(tap z-by spends.raw-tx)
      =|  children=(z-map hash output)
      |-  ^-  outputs
      ?~  spends-list
        %-  ~(gas z-in *(z-set output))
        ~(val z-by children)
      =/  sp=spend  +.i.spends-list
      =/  sed-list=(list seed)
        ?-  -.sp
          %0  ~(tap z-in seeds.+.sp)
          %1  ~(tap z-in seeds.+.sp)
        ==
      =.  children
        %+  roll  sed-list
        |=  [sed=seed acc=_children]
        =/  key=hash  lock-root.sed
        =/  mchild=(unit output)  (~(get z-by acc) key)
        ?^  mchild
          =*  child  u.mchild
          =/  new-seeds=seeds  (~(put z-in seeds.child) sed)
          =/  new-assets=coins  (add assets.note.child gift.sed)
          ::  normalize: strip output-source before hashing to ensure consistent
          ::  tree structure
          =/  normalized-seeds=seeds
            %-  ~(gas z-in *seeds)
            %+  turn  ~(tap z-in new-seeds)
            |=(s=seed s(output-source ~))
          =/  src-hash=hash  (hash:seeds normalized-seeds)
          =/  src=source  [src-hash %.n]
          ~|  "build-outputs: v0 note detected"
          ?>  ?=(@ -.note.child)
          =/  updated-child=output
            :_  new-seeds
            %=  note.child
              assets  new-assets
              name    (new-v1:nname [lock-root.sed src])
              note-data  (~(uni z-by note-data.note.child) note-data.sed)
            ==
          (~(put z-by acc) key updated-child)
        =/  single=seeds  (~(put z-in *seeds) sed)
        ::  normalize: strip output-source before hashing to ensure consistent
        ::  tree structure
        =/  normalized-single=seeds
          (~(put z-in *seeds) sed(output-source ~))
        =/  sh=hash  (hash:seeds normalized-single)
        =/  src=source  [sh %.n]
        =/  note1=nnote-1
          %*  .  *nnote-1
            version      %1
            origin-page  page-number
            name         (new-v1:nname [lock-root.sed src])
            note-data    note-data.sed
            assets       gift.sed
          ==
        =/  out=output  [note1 single]
        (~(put z-by acc) key out)
      $(spends-list t.spends-list)
    --
  ::
  ++  get
    |_  =form
    ++  id
      ^-  tx-id
      id.raw-tx.form
    ::
    ++  total-fees
      ^-  coins
      (roll-fees:spends spends.raw-tx.form)
    ::
    ++  size  ~(size get:raw-tx raw-tx.form)
    --
  --
--
