/=  dk  /apps/dumbnet/lib/types
/=  sp  /common/stark/prover
/=  mine  /common/pow
/=  dumb-transact  /common/tx-engine
/=  asert  /apps/dumbnet/lib/asert
::  Build once at module import; state-parameterized doors reuse this value.
/=  legacy-checkpoints  /dat/legacy-ai-checkpoints
/=  *  /common/h-zoon
::
::  this library is where _every_ update to the consensus state
::  occurs, no matter how minor.
~%  %consensus  ..ut  ~
|_  [c=consensus-state:dk d=derived-state:dk =blockchain-constants:dumb-transact]
+*  t  ~(. dumb-transact blockchain-constants)
::
::  assert preconditions, provide reason for failure
++  apt
  ^-  (unit @tas)
  ?.  ~(apt h-by blocks-needed-by.c)  `%inapt-blocks-needed-by
  ?.  ~(apt h-in excluded-txs.c)  `%inapt-excluded-txs
  ?.  ~(apt h-by spent-by.c)  `%inapt-spent-by
  ?.  ~(apt h-by pending-blocks.c)  `%inapt-pending-blocks
  ?.  ~(apt h-by balance.c)  `%inapt-balance
  ?.  ~(apt h-by txs.c)  `%inapt-txs
  ::  these would take too long but a full semantic verification would include them
  ::?.  ~(apt h-by raw-txs.c)  `%inapt-raw-txs
  ::?.  ~(apt h-by blocks.c)  `%inapt-blocks
  ::?.  ~(apt h-by min-timestamps.c)  `%inapt-min-timestamps
  ::?.  ~(apt h-by epoch-start.c)  `%inapt-epoch-start
  ::?.  ~(apt h-by targets.c)  `%inapt-targets
  ?.  =(excluded-txs.c (~(int h-in excluded-txs.c) ~(key h-by raw-txs.c)))
    `%extra-excluded-txs
  ?.  =(*(h-set tx-id:t) (~(int h-in excluded-txs.c) ~(key h-by blocks-needed-by.c)))
    `%excluded-txs-arent
  ?.  =(excluded-txs.c (~(dif h-in ~(key h-by raw-txs.c)) ~(key h-by blocks-needed-by.c)))
    `%txs-fell-through-cracks
  ~
::
::  repair a bad state
++  repair
  ~/  %repair
  |=  reason=@tas
  ~&  [%repair reason]
  |-  ^-  consensus-state:dk
  ?+  reason  ~|  [%cannot-repair reason]  !!
      %extra-excluded-txs
    $(reason %txs-fell-through-cracks)
  ::
      %excluded-txs-arent
    $(reason %txs-fell-through-cracks)
  ::
      %txs-fell-through-cracks
    =/  rtx=(h-map tx-id:t *)  raw-txs.c
    =/  bnb=(h-map tx-id:t *)  blocks-needed-by.c
    c(excluded-txs ~(key h-by (~(dif h-by rtx) bnb)))
  ==
::
::  check for bad state, repair if necessary
++  check-and-repair
  |-  ^-  consensus-state:dk
  =/  reason  apt
  ?~  reason  c
  $(c (repair u.reason))
::
++  has-raw-tx
  ~/  %has-raw-tx
  |=  tid=tx-id:t
  ^-  ?
  (~(has h-by raw-txs.c) tid)
::
++  get-raw-tx
  ~/  %get-raw-tx
  |=  tid=tx-id:t
  ^-  (unit raw-tx:t)
  =/  tx  (~(get h-by raw-txs.c) tid)
  ?~  tx  ~  `raw-tx.u.tx
::
++  got-raw-tx
  ~/  %got-raw-tx
  |=  tid=tx-id:t
  ^-  raw-tx:t
  (need (get-raw-tx tid))
::
::  checkpointed digests for chain stability
::    phase-2 cutover of 014-aletheia pins both the ASERT anchor block
::    (height 65,499) and the first ASERT block (height 65,500) so any
::    competing block at either height is rejected network-wide. the
::    anchor digest is the same digest the phase-1 +find-anchor-min-ts
::    helper would have walked to; pinning it freezes the median-of-11
::    asert-anchor-min-timestamp now baked into blockchain-constants.
++  checkpointed-digests
  ^-  (z-map page-number:t hash:t)
  %-  ~(gas z-by *(z-map page-number:t hash:t))
  :~  [%65.500 (from-b58:hash:t '4dr8f3hWcQfgSMUrKRcNb1Z4nwzECbbUuqDYUp8G4WF6G5ocFXzPp2')]
      [%65.499 (from-b58:hash:t 'vYekzUpi6o95oA6qHfvcq9kVRzFMZLuUw33YxXQRqNCvBHwU7wys73')]
      [%16.128 (from-b58:hash:t 'ANjtb2YNFo3cAtLVkjkXXP2DJ2S5ZvByywpxgAa1UhxXM5f8YmiJLWX')]
      [%4.032 (from-b58:hash:t 'DhaVTgMz6CMy3ZG3vsci1z9U2Gg7WZL6y3g7bZzfJLUbus1rd8j4BQU')]
      [%2.448 (from-b58:hash:t '9EChUtcNJumW5DDYgS6UP5UHfHtD6vFH7HoSqjmTuWP2Px6JdpxaR23')]
      [%720 (from-b58:hash:t 'C4vJRnFNHCLHKHVRJGiYeoiYXS7CyTGrVk2ibEv95HQiZoxRvtr5SRQ')]
      [%144 (from-b58:hash:t '3rbqdep8HLqwwkW4YvZazVPYZpbqsFbqHCfEKGt13GVUUzA9ToDCsxT')]
      [%0 (from-b58:hash:t '7pR2bvzoMvfFcxXaHv4ERm8AgEnExcZLuEsjNgLkJziBkqBLidLg39Y')]
  ==
::
::  Immutable realnet identities for incoming checkpoint admission.
++  checkpoint-digest
  |=  height=page-number:t
  ^-  (unit hash:t)
  =/  dense  (~(get z-by legacy-checkpoints) height)
  ?^  dense  dense
  (~(get z-by checkpointed-digests) height)
::
::  Deterministic ZK proof version for a block height. This is authoritative
::  before AI activation and remains the ZK branch of the post-activation
::  version predicate. Persisted post-activation block IDs use
::  +block-id-to-proof-version because they may be ZK or AI.
++  height-to-proof-version-legacy
  |=  height=page-number:t
  ^-  proof-version:sp
  ?:  (gte height zk-pow-v5-phase:page:t)
    %5
  ?:  (gte height proof-version-3-start)
    %3
  ?:  (gte height proof-version-2-start)
    %2
  ?:  (gte height proof-version-1-start)
    %1
  %0
::  The height-selected version is always the ZK proof version.  AI-PoW uses
::  its own artifact discriminator and is admitted by +proof-version-valid-at-height.
++  height-to-proof-version
  |=  height=page-number:t
  ^-  proof-version:sp
  (height-to-proof-version-legacy height)
::
::  Proof versions are selected by block height.  Keep this predicate shared
::  by normal and genesis validation so height zero cannot bypass the schedule.
++  proof-version-valid
  ~/  %proof-version-valid
  |=  [height=page-number:t =proof:sp]
  ^-  ?
  =((height-to-proof-version height) version.proof)
::
::  Check every proof kind against the same history. Realnet requires a dense
::  entry at each height in [126000,154500); outside it, enforce configured pins.
::  Only the genesis seal identifies a fakenet; constants and proof-checking
::  flags do not exempt realnet.
++  checkpoint-digest-valid
  ~/  %checkpoint-digest-valid
  |=  [height=page-number:t digest=hash:t =genesis-seal:t]
  ^-  ?
  ?~  genesis-seal
    %.n
  ?:  !=(realnet-genesis-msg:dk msg-hash.u.genesis-seal)
    %.y
  ?:  ?&  (gte height 126.000)
          (lth height 154.500)
      ==
    =/  expected  (~(get z-by legacy-checkpoints) height)
    ?~  expected  %.n
    =(digest u.expected)
  =/  expected  (checkpoint-digest height)
  ?~  expected  %.y
  =(digest u.expected)
::
++  pow-artifact-shape-valid
  |=  pow=*
  ^-  ?
  ?:  ?=([%ai-pow *] pow)
    (ai-pow-artifact-resource-ok:t pow)
  ?|  ?=([%0 * * *] pow)
      ?=([%1 * * *] pow)
      ?=([%2 * * *] pow)
      ?=([%3 * * *] pow)
      ?=([%5 * * *] pow)
  ==
::
::  What block to start using proof version 3
++  proof-version-3-start  119.400
:: What block to start using proof version 2
++  proof-version-2-start  12.000
::  What block to start using proof version 1
++  proof-version-1-start  6.750
::
::  Persisted version %4 identifies the structured AI artifact. ZK proof
::  streams use versions %0 through %3 and %5.
++  version-to-puzzle-type
  |=  version=proof-version:sp
  ^-  ?(%dumb-zkpow %ai-pow)
  ?:  ?=(%4 version)  %ai-pow
  %dumb-zkpow
:::
::  Page.pow is generic so recursive AI certificates do not expand in every
::  consumer.  This recovers the persisted discriminator.
++  pow-artifact-to-proof-version
  |=  pow=*
  ^-  proof-version:sp
  ?:  ?=([%ai-pow *] pow)
    %4
  =/  prf=(unit proof:sp)  ((soft proof:sp) pow)
  ?~  prf  %0
  version.u.prf
::  No raw proof stream may claim the AI discriminator.
++  legacy-v4-proof-artifact
  |=  pow=*
  ^-  ?
  ?:  ?=([%ai-pow *] pow)
    %.n
  ?=([%4 * * *] pow)
::
::
::  +block-compute-work: a block's heaviness contribution.
::
:::  Before the dual-puzzle phase this is the ZK work formula on the block's own
:::  target, unchanged, so every historical block keeps the accumulated work it
:::  was accepted with.
:::
:::  From the dual-puzzle phase on, heaviness is the expected work at the block's
:::  own target for the puzzle named by its pow artifact, priced in
:::  ZKPoW-attempt-equivalents at the height-selected exchange rate. It therefore
:::  reads the pow artifact: a block whose target is cheap for its puzzle earns
:::  proportionally less, so neither puzzle's ASERT discount can subsidize a
:::  reorg. ASERT block shares follow each lane's ideal interval, while
:::  normalized work rates follow the declared capacity anchors.
::
::  Single source of truth for a block's work: validation heaviness AND the
::  finalized block's stored accumulated-work MUST both use it.
++  block-compute-work
  |=  pag=page:t
  ^-  bignum:bignum:t
  =/  puzzle=?(%dumb-zkpow %ai-pow)
    =/  pow-unit  ~(pow get:page:t pag)
    ?~  pow-unit  %dumb-zkpow
    (version-to-puzzle-type (pow-artifact-to-proof-version u.pow-unit))
  %+  block-work-at:page:t  ~(height get:page:t pag)
  [puzzle ~(target get:page:t pag)]
::
::  +block-id-to-proof-version: returns the proof version of an
::  already-accepted block. Post-activation versions are recorded in
::  consensus-state-11; pre-activation versions are height-derived.
++  block-id-to-proof-version
  |=  bid=block-id:t
  ^-  proof-version:sp
  =/  cached=(unit proof-version:sp)  (~(get h-by block-versions.c) bid)
  ?^  cached  u.cached
  =/  pag=local-page:t  (~(got h-by blocks.c) bid)
  (height-to-proof-version-legacy ~(height get:local-page:t pag))
::
::  +block-id-to-puzzle-type: composition. Consumers walking
::  ancestors should use this.
++  block-id-to-puzzle-type
  |=  bid=block-id:t
  ^-  ?(%dumb-zkpow %ai-pow)
  (version-to-puzzle-type (block-id-to-proof-version bid))
::
::  Pre-activation blocks require the height-selected ZK version.  At and after
::  AI activation, the same ZK version or the structured AI discriminator %4
::  is valid.
++  proof-version-valid-at-height
  |=  [version=proof-version:sp height=page-number:t]
  ^-  ?
  =/  zk-version=proof-version:sp  (height-to-proof-version-legacy height)
  ?:  (gte height ai-pow-activation-height.blockchain-constants)
    ?|  ?=(%4 version)
        =(version zk-version)
    ==
  =(version zk-version)
::
::
::  +set-genesis-seal: set .genesis-seal
++  set-genesis-seal
  ~/  %set-genesis-seal
  |=  [height=page-number:t msg-hash=@t]
  ^-  consensus-state:dk
  ~>  %slog.[0 'set-genesis-seal: Setting genesis seal']
  =/  seal  (new:genesis-seal:t height msg-hash)
  c(genesis-seal seal)
::
++  add-btc-data
  ~/  %add-btc-data
  |=  btc-hash=(unit btc-hash:t)
  ^-  consensus-state:dk
  ?:  =(~ btc-hash)
    ~>  %slog.[0 'add-btc-data: Not checking Bitcoin block hash for genesis block']
    c(btc-data `btc-hash)
  ~>  %slog.[0 'add-btc-data: Received Bitcoin block hash, waiting to hear Nockchain genesis block!']
  c(btc-data `btc-hash)
::
++  inputs-in-heaviest-balance
  ~/  %inputs-in-heaviest-balance
  |=  raw=raw-tx:t
  ^-  ?
  (inputs-in-balance raw get-cur-balance)
::
++  inputs-in-balance
  ~/  %inputs-in-balance
  |=  [raw=raw-tx:t balance=(h-map nname:t nnote:t)]
  ^-  ?
  ::  %.y: every input named by .raw is present in .balance
  ::  %.n: at least one input named by .raw is absent from .balance
  ::
  ::  probe the balance map directly for each of the tx's (few) inputs
  ::  (O(k log n)) rather than materializing the entire balance key-set and
  ::  diffing against it (O(n log n) plus n allocations). the input-set is
  ::  tiny; .balance is the full UTXO set, so the old key-set form did work
  ::  proportional to the whole chain's notes on every single transaction.
  %-  ~(all z-in ~(input-names get:raw-tx:t raw))
  |=  =nname:t
  (~(has h-by balance) nname)
::
++  get-cur-height
  ^-  page-number:t
  ~(height get:local-page:t (~(got h-by blocks.c) (need heaviest-block.c)))
::
::  A stored genesis page may omit its empty balance from the index.
++  get-block-balance
  |=  bid=block-id:t
  ^-  (unit (h-map nname:t nnote:t))
  ?~  pag=(~(get h-by blocks.c) bid)
    ~
  =/  balance  (~(get h-by balance.c) bid)
  ?^  balance  balance
  ?:  =(*page-number:t ~(height get:local-page:t u.pag))
    `*(h-map nname:t nnote:t)
  ~
::
++  get-cur-balance
  ^-  (h-map nname:t nnote:t)
  ?~  heaviest-block.c
    ~>  %slog.[1 'get-cur-balance: No known blocks, balance is empty']
    *(h-map nname:t nnote:t)
  =/  heaviest-page=local-page:t
    (~(got h-by blocks.c) u.heaviest-block.c)
  ?~  balance=(get-block-balance u.heaviest-block.c)
    ~|  'get-cur-balance: Missing balance for non-genesis heaviest block'
    !!
  u.balance
::
::  +compute-target: find the new target
::
::    this is supposed to be mathematically identical to
::    https://github.com/bitcoin/bitcoin/blob/master/src/pow.cpp
::
::    note that this works differently from what you might expect.
::    we/bitcoin compute "target" where the larger the number is,
::    the easier the block is to find. difficulty is just a human
::    friendly form to read target in. that's why this appears
::    backwards, where e.g. an epoch that takes 2x as long as the
::    desired duration results in doubling the target.
++  compute-target
  ~/  %compute-target
  |=  [bid=block-id:t prev-target=bignum:bignum:t]
  ^-  bignum:bignum:t
  (compute-target-raw (compute-epoch-duration bid) prev-target)
::
::  +compute-target-raw: helper for +compute-target
::
::    makes it easier for unit tests. we currently do not use
::    bignum arithmetic due to lack of testing and it not yet
::    being necessary. once consensus logic starts being run
::    in the zkvm, we will need to change to bignum arithmetic.
++  compute-target-raw
  ~/  %compute-target-raw
  |=  [epoch-dur=@ prev-target-bn=bignum:bignum:t]
  ^-  bignum:bignum:t
  =/  prev-target-atom=@  (merge:bignum:t prev-target-bn)
  =/  capped-epoch-dur=@
    ?:  (lth epoch-dur quarter-ted:t)
      quarter-ted:t
    ?:  (gth epoch-dur quadruple-ted:t)
      quadruple-ted:t
    epoch-dur
  =/  next-target-atom=@
    %+  div
      (mul prev-target-atom capped-epoch-dur)
    target-epoch-duration:t
  =/  next-target-bn=bignum:bignum:t
    ?:  (gth next-target-atom max-target-atom:t)
      max-target:t
    (chunk:bignum:t next-target-atom)
  ?:  =(prev-target-atom next-target-atom)
    next-target-bn
  ~>  %slog.[0 (cat 3 'compute-target: Previous target: ' (rsh [3 2] (scot %ui prev-target-atom)))]
  ~>  %slog.[0 (cat 3 'compute-target: New target: ' (rsh [3 2] (scot %ui next-target-atom)))]
  next-target-bn
::
:::
+$  asert-anchor  [activation-height=@ target=@ min-timestamp=(unit @) ideal-block-time=@ half-life=@ maximum-target=@]
:::
::  Rows bind a first child height, target, optional fixed timestamp, ASERT
::  timing, and target ceiling. The predecessor is the anchor.
++  asert-target-for-rate
  |=  [proofs-per-second=@ ideal-block-time=@]
  ^-  @
  (div max-target-atom:t (mul proofs-per-second ideal-block-time))
:::
++  asert-anchor-min-timestamp
  |=  min-timestamp=@
  ^-  (unit @)
  ?:  =(0 min-timestamp)  ~
  `min-timestamp
:::
++  zk-asert-anchor-schedule
  ^-  (list asert-anchor)
  :~  [(need consensus-batch-phase:page:t) consensus-batch-zk-anchor-target:page:t ~ zk-pow-v5-zk-ideal-block-time:page:t half-life.zk-asert-post-ai.blockchain-constants max-target-atom:t]
      [harden-phase:page:t asert-reset-zk-anchor-target:page:t ~ zk-pow-v5-zk-ideal-block-time:page:t half-life.zk-asert-post-ai.blockchain-constants max-target-atom:t]
      [zk-pow-v5-phase:page:t zk-pow-v5-zk-anchor-target:page:t ~ zk-pow-v5-zk-ideal-block-time:page:t half-life.zk-asert-post-ai.blockchain-constants max-target-atom:t]
      [phase.zk-asert-post-ai.blockchain-constants anchor-target-atom.zk-asert-post-ai.blockchain-constants (asert-anchor-min-timestamp anchor-min-timestamp.zk-asert-post-ai.blockchain-constants) ideal-block-time.zk-asert-post-ai.blockchain-constants half-life.zk-asert-post-ai.blockchain-constants max-target-atom:t]
      [proof-version-3-start (asert-target-for-rate 3.000.000 ideal-block-time.zk-asert.blockchain-constants) ~ ideal-block-time.zk-asert.blockchain-constants half-life.zk-asert.blockchain-constants max-target-atom:t]
      [112.500 (asert-target-for-rate 3.000.000 ideal-block-time.zk-asert.blockchain-constants) ~ ideal-block-time.zk-asert.blockchain-constants half-life.zk-asert.blockchain-constants max-target-atom:t]
      [phase.zk-asert.blockchain-constants anchor-target-atom.zk-asert.blockchain-constants (asert-anchor-min-timestamp anchor-min-timestamp.zk-asert.blockchain-constants) ideal-block-time.zk-asert.blockchain-constants half-life.zk-asert.blockchain-constants max-target-atom:t]
  ==
::::
++  ai-asert-anchor-schedule
  ^-  (list asert-anchor)
  :~  [(need consensus-batch-phase:page:t) consensus-batch-ai-anchor-target:page:t ~ zk-pow-v5-ai-ideal-block-time:page:t half-life.ai-asert.blockchain-constants max-ai-target-atom:t]
      [harden-phase:page:t zk-pow-v5-ai-anchor-target:page:t ~ zk-pow-v5-ai-ideal-block-time:page:t half-life.ai-asert.blockchain-constants max-ai-target-atom:t]
      [zk-pow-v5-phase:page:t zk-pow-v5-ai-anchor-target:page:t ~ zk-pow-v5-ai-ideal-block-time:page:t half-life.ai-asert.blockchain-constants max-ai-target-atom:t]
      [phase.ai-asert.blockchain-constants anchor-target-atom.ai-asert.blockchain-constants (asert-anchor-min-timestamp anchor-min-timestamp.ai-asert.blockchain-constants) ideal-block-time.ai-asert.blockchain-constants half-life.ai-asert.blockchain-constants max-ai-target-atom:t]
  ==
:::
++  asert-anchor-schedules
  ^-  (map @tas (list asert-anchor))
  =/  schedules  *(map @tas (list asert-anchor))
  =.  schedules  (~(put by schedules) %zk zk-asert-anchor-schedule)
  (~(put by schedules) %ai ai-asert-anchor-schedule)
:::
::  The highest scheduled phase at or below the child height is active. Equal
::  phases use the earliest schedule row.
++  active-asert-anchor
  |=  [puzzle-type=@tas child-height=@]
  ^-  (unit asert-anchor)
  =/  schedule=(unit (list asert-anchor))
    (~(get by asert-anchor-schedules) puzzle-type)
  ?~  schedule  ~
  =/  anchors=(list asert-anchor)  u.schedule
  =/  best=(unit asert-anchor)  ~
  |-
  ?~  anchors  best
  =/  anchor=asert-anchor  i.anchors
  ?:  (lth child-height activation-height.anchor)
    $(anchors t.anchors)
  ?~  best
    $(best `anchor, anchors t.anchors)
  ?:  (gth activation-height.anchor activation-height.u.best)
    $(best `anchor, anchors t.anchors)
  $(anchors t.anchors)
:::
:::  Dynamic ASERT re-pins resolve through the O(1), puzzle-keyed branch cache.
:::  The exact anchor block may be read directly so a node upgraded while parked
:::  at the predecessor can seed the new cache without replaying that block.
++  get-asert-anchor-min-timestamp
  |=  [puzzle-type=@tas anchor-height=@ block-id=block-id:t]
  ^-  @
  =/  timestamps=(unit (h-map block-id:t @))
    (~(get by asert-anchor-min-timestamps.c) puzzle-type)
  =/  timestamp=(unit @)
    ?~  timestamps  ~
    (~(get h-by u.timestamps) block-id)
  ?^  timestamp  u.timestamp
  =/  block=local-page:t  (~(got h-by blocks.c) block-id)
  ?:  =(anchor-height ~(height get:local-page:t block))
    (~(got h-by min-timestamps.c) block-id)
  ~|  %missing-asert-anchor-timestamp-cache  !!
:::
++  delete-asert-anchor-min-timestamps
  |=  [block-id=block-id:t timestamps=(map @tas (h-map block-id:t @))]
  ^-  (map @tas (h-map block-id:t @))
  %+  roll  ~(tap by timestamps)
  |=  [[puzzle-type=@tas timestamp-map=(h-map block-id:t @)] updated=_timestamps]
  (~(put by updated) puzzle-type (~(del h-by timestamp-map) block-id))
:::
::  Puzzle schedules define every ASERT pin. The retained branch state supplies
::  only the per-puzzle virtual height and latest median timestamp.
++  post-ai-parent-state
  |=  parent-digest=block-id:t
  ^-  puzzle-asert-state:dk
  =/  cached=(unit puzzle-asert-state:dk)
    (~(get h-by puzzle-asert-states.d) parent-digest)
  ?^  cached  u.cached
  =/  parent=local-page:t  (~(got h-by blocks.c) parent-digest)
  =/  parent-height=page-number:t  ~(height get:local-page:t parent)
  ?>  ?|  =(*page-number:t parent-height)
          (lth parent-height ai-pow-activation-height.blockchain-constants)
      ==
  :*  zk-count=0
      ai-count=0
      zk-head=~
      ai-head=~
  ==
:::
++  compute-target-zk-asert
  |=  [child-height=@ parent-digest=block-id:t]
  ^-  bignum:bignum:t
  ?.  (gte child-height phase.zk-asert-post-ai.blockchain-constants)
    (compute-target-asert %zk child-height parent-digest)
  =/  state
    ?:  (puzzle-asert-reset-at:page:t child-height)
      *puzzle-asert-state:dk
    (post-ai-parent-state parent-digest)
  =/  current-min-ts=(unit @)
    ?~  zk-head.state  ~
    `(~(got h-by min-timestamps.c) u.zk-head.state)
  (compute-target-asert-on-lineage %zk child-height +(zk-count.state) 0 current-min-ts parent-digest)
:::
++  compute-target-asert
  ~/  %compute-target-asert
  |=  [puzzle-type=@tas child-height=@ parent-digest=block-id:t]
  ^-  bignum:bignum:t
  =/  anchor=(unit asert-anchor)
    (active-asert-anchor puzzle-type child-height)
  ?~  anchor
    ~|  %missing-asert-anchor  !!
  (compute-target-asert-on-lineage puzzle-type child-height child-height (dec activation-height.u.anchor) `(~(got h-by min-timestamps.c) parent-digest) parent-digest)
:::
++  compute-target-asert-on-lineage
  |=  [puzzle-type=@tas child-height=@ virtual-height=@ anchor-virtual-height=@ latest-min-ts=(unit @) parent-digest=block-id:t]
  ^-  bignum:bignum:t
  =/  anchor=(unit asert-anchor)
    (active-asert-anchor puzzle-type child-height)
  ?~  anchor
    ~|  %missing-asert-anchor  !!
  =/  anchor-height=@  (dec activation-height.u.anchor)
  =/  anchor-min-ts=@
    ?^  min-timestamp.u.anchor
      u.min-timestamp.u.anchor
    (get-asert-anchor-min-timestamp puzzle-type anchor-height parent-digest)
  =/  current-min-ts=@
    ?^  latest-min-ts  u.latest-min-ts
    anchor-min-ts
  %-  chunk:bignum:t
  %-  compute-target:asert
  :*  target.u.anchor
      anchor-min-ts
      anchor-virtual-height
      current-min-ts
      virtual-height
      ideal-block-time.u.anchor
      half-life.u.anchor
      maximum-target.u.anchor
  ==
:::
++  compute-target-ai-asert
  |=  [child-height=@ parent-digest=block-id:t]
  ^-  bignum:bignum:t
  =/  state
    ?:  (puzzle-asert-reset-at:page:t child-height)
      *puzzle-asert-state:dk
    (post-ai-parent-state parent-digest)
  =/  current-min-ts=(unit @)
    ?~  ai-head.state  ~
    `(~(got h-by min-timestamps.c) u.ai-head.state)
  (compute-target-asert-on-lineage %ai child-height +(ai-count.state) 0 current-min-ts parent-digest)
:::
::  Dynamic anchors are retained in an independent block map per puzzle type.
++  update-asert-anchor-min-timestamps
  |=  [puzzle-type=@tas pag=page:t]
  ^-  consensus-state:dk
  =/  height=@  ~(height get:page:t pag)
  =/  child-anchor=(unit asert-anchor)
    (active-asert-anchor puzzle-type +(height))
  ?~  child-anchor
    c
  ?^  min-timestamp.u.child-anchor
    c
  =/  anchor-height=@  (dec activation-height.u.child-anchor)
  =/  block-id=block-id:t  ~(digest get:page:t pag)
  =/  anchor-min-ts=@
    ?:  =(height anchor-height)
      (~(got h-by min-timestamps.c) block-id)
    ?:  =(height +(anchor-height))
      (~(got h-by min-timestamps.c) ~(parent get:page:t pag))
    (get-asert-anchor-min-timestamp puzzle-type anchor-height ~(parent get:page:t pag))
  =/  timestamp-map=(h-map block-id:t @)
    ?~  existing=(~(get by asert-anchor-min-timestamps.c) puzzle-type)
      *(h-map block-id:t @)
    u.existing
  c(asert-anchor-min-timestamps (~(put by asert-anchor-min-timestamps.c) puzzle-type (~(put h-by timestamp-map) block-id anchor-min-ts)))
::
::  +build-ai-candidate: build the AI-puzzle variant of a ZK candidate block.
::
:::    Post-ai-activation the miner builds ONE candidate, targeted for the ZK
:::    puzzle. The AI variant keeps the SAME transactions and protocol-fund
:::    recipient bound to the AI ASERT target: an AI certificate commits to the
:::    block commitment + target, so an AI block must carry
:::    +compute-target-ai-asert (validation rejects any other target as
:::    %page-target-invalid). This deterministically:
:::      - re-targets to the AI ASERT target from the parent's branch-local AI
:::        lineage and recomputes accumulated-work with the per-puzzle work
:::        (+block-work-at, matching validation's +block-compute-work);
:::      - rebuilds the coinbase from the start with +protocol-fund-address via
:::        the same +new-with-fund-share the ZK candidate uses. `shares` is the
:::        miner's coinbase split; fees are recovered from the ZK candidate's
:::        coinbase total so the miner-side split matches the ZK candidate's,
:::        keeping this a pure function of (zk-cand, shares).
::    Emission (the %mine-ai effect) and +do-pow (reconstructing the block from an
::    AI solution) both call this on the same candidate + shares, so the
::    commitments match and the solved certificate validates. Validation never
::    calls this — it reads the submitted block's own coinbase — so `shares` is a
::    miner-only input.
::
::    PRE-asert the AI candidate IS the ZK candidate: validation's target check
::    and +block-compute-work are both epoch/ZK pre-asert, so re-targeting to the
::    AI ASERT target here would make validation reject the block as
::    %page-target-invalid. AI blocks only diverge from ZK post-asert. (On mainnet
::    AI activates well after asert, so this only matters on fakenets that
::    activate AI early.)
++  build-ai-candidate
  |=  [zk-cand=page:t shares=shares:t]
  ^-  page:t
  =/  candidate-height=@  ~(height get:page:t zk-cand)
  ?.  (post-asert-activation:t candidate-height)
    zk-cand
  =/  parent-bid=block-id:t  ~(parent get:page:t zk-cand)
  =/  ai-target=bignum:bignum:t  (compute-target-ai-asert candidate-height parent-bid)
  =/  parent-work=@
    =/  par=page:t  (to-page:local-page:t (~(got h-by blocks.c) parent-bid))
    (merge:bignum:t ~(accumulated-work get:page:t par))
  =/  ai-work=bignum:bignum:t
    %-  chunk:bignum:t
    %+  add  parent-work
    (merge:bignum:t (block-work-at:page:t candidate-height %ai-pow ai-target))
  ::  The %ai-pow coinbase uses the same protocol-fund recipient as the ZK
  ::  candidate. Emission is fixed by height; fees are the ZK candidate's
  ::  coinbase total minus the subsidy, so the miner-side split reproduces the
  ::  ZK candidate's exactly.
  =/  ai-coinbase
    =/  zk-cb=coinbase-split:t  ~(coinbase get:page:t zk-cand)
    =/  zk-total=coins:t
      ?-  -.zk-cb
        %0  (roll ~(val z-by +.zk-cb) |=([c=coins:t sum=coins:t] (add c sum)))
        %1  (roll ~(val z-by +.zk-cb) |=([c=coins:t sum=coins:t] (add c sum)))
      ==
    =/  emission=coins:t  (emission-calc:coinbase:t candidate-height)
    =/  fees=coins:t      (sub zk-total emission)
    (new-with-fund-share:v1:coinbase-split:t emission fees shares)
  =.  zk-cand
    ?^  -.zk-cand  zk-cand(target ai-target)  zk-cand(target ai-target)
  =.  zk-cand
    ?^  -.zk-cand  zk-cand(accumulated-work ai-work)  zk-cand(accumulated-work ai-work)
  =.  zk-cand
    ?^  -.zk-cand  zk-cand  zk-cand(coinbase ai-coinbase)
  =.  zk-cand
    ?^  -.zk-cand  zk-cand(digest (compute-digest:page:t zk-cand))  zk-cand(digest (compute-digest:page:t zk-cand))
  zk-cand
::
::  +compute-epoch-duration: computes the duration of an epoch in seconds
::
::    to mitigate certain types of "time warp" attacks, the timestamp we mark
::    as the end of an epoch is the median time of the last 11 blocks in the
::    epoch. this also happens to be the min timestamp for the first block
::    in the following epoch, which is already kept track of in
::    .min-timestamps, where the value at a given block-id is the min
::    timestamp of block that has that block-id as its parent. thus
::    the duration of a given epoch is the difference between the minimum timestamp
::    of the first block of the next epoch and the first block of the current
::    epoch.
++  compute-epoch-duration
  ~/  %compute-epoch-duration
  |=  last-block=block-id:t
  ^-  @
  =/  prev-last-block=block-id:t
    (~(got h-by epoch-start.c) last-block)
  =/  epoch-start=@
    (~(got h-by min-timestamps.c) prev-last-block)
  =/  epoch-end=@
    (~(got h-by min-timestamps.c) last-block)
  ~|  "compute-epoch-duration: Time warp attack: Negative epoch duration"
  (sub epoch-end epoch-start)
::
::  +check-size: check on page size, requires all raw-tx
++  check-size
  ~/  %check-size
  |=  pag=page:t
  ^-  ?
  %+  lte
    %+  add
      (compute-size-without-txs:page:t pag)
    (txs-size-by-id:page:t pag got-raw-tx)
  max-block-size:t
::
++  coinbase-version-valid-at-height
  |=  pag=page:t
  ^-  ?
  =/  cb=coinbase-split:t  ~(coinbase get:page:t pag)
  =/  height=page-number:t  ~(height get:page:t pag)
  ?-  -.cb
    %0  (lth height v1-phase.blockchain-constants)
    %1  (gte height v1-phase.blockchain-constants)
  ==
::
++  accept-page
  ~/  %accept-page
  |=  [pag=page:t acc=tx-acc:t now=@da]
  ^-  consensus-state:dk
  ::  update balance
  ::
  =?  balance.c  !=(*(h-map nname:t nnote:t) balance.acc)
    ::  if balance.acc is empty, this would still add the following to balance.c,
    ::  so we do it conditionally.
    (~(put h-by balance.c) ~(digest get:page:t pag) balance.acc)
  =/  cb=coinbase-split:t  ~(coinbase get:page:t pag)
  =/  height=page-number:t  ~(height get:page:t pag)
  =/  coinbases=(list coinbase:t)
    ?-  -.cb
      %0
        ::  v0 coinbase only allowed before v1-phase
        ?:  (gte height v1-phase.blockchain-constants)
          ~|  %v0-coinbase-after-cutoff  !!
        %+  turn  ~(tap z-in ~(key z-by +.cb))
        |=  =sig:t
        (new:v0:coinbase:t pag sig)
      %1
        ::  v1 coinbase only allowed at or after v1-phase
        ?:  (lth height v1-phase.blockchain-constants)
          ~|  %v1-coinbase-before-activation  !!
        %+  turn  ~(tap z-in ~(key z-by +.cb))
        |=  h=hash:t
        (new:coinbase:t pag (~(put z-in *(z-set hash:t)) h))
    ==
  =.  balance.c
    %+  roll  coinbases
    |=  [=coinbase:t bal=_balance.c]
    (~(put h-bi bal) ~(digest get:page:t pag) ~(name get:nnote:t coinbase) coinbase)
  ::  update txs
  ::
  =.  txs.c
    %-  ~(rep h-by txs.acc)
    |=  [[=tx-id:t =tx:t] txs=_txs.c]
    (~(put h-bi txs) ~(digest get:page:t pag) tx-id tx)
  ::
  ::  update epoch map. the first block-id in an epoch maps to its parent,
  ::  and each subsequent block maps to the same block-id as the first. this is helpful
  ::  bookkeeping to avoid a length pointer chase of parent of parent of...
  ::  when reaching the end of an epoch and needing to compute its length.
  =.  epoch-start.c
    ?:  =(*page-number:t ~(height get:page:t pag))
      ::  genesis block is also considered the last block of the "0th" epoch.
      (~(put h-by epoch-start.c) ~(digest get:page:t pag) ~(digest get:page:t pag))
    ?:  =(0 ~(epoch-counter get:page:t pag))
      (~(put h-by epoch-start.c) ~(digest get:page:t pag) ~(parent get:page:t pag))
    %-  ~(put h-by epoch-start.c)
    :-  ~(digest get:page:t pag)
    (~(got h-by epoch-start.c) ~(parent get:page:t pag))
  =.  min-timestamps.c  (update-min-timestamps now pag)
  =.  c  (update-asert-anchor-min-timestamps %zk pag)
  =.  c  (update-asert-anchor-min-timestamps %ai pag)
  ::
  =.  targets.c
    ?:  (post-asert-activation:t ~(height get:page:t pag))
      =/  pow  (need ~(pow get:page:t pag))
      =/  target=bignum:bignum:t
        ?:  ?=([%ai-pow *] pow)
          (compute-target-ai-asert ~(height get:page:t pag) ~(parent get:page:t pag))
        (compute-target-zk-asert ~(height get:page:t pag) ~(parent get:page:t pag))
      (~(put h-by targets.c) ~(digest get:page:t pag) target)
    ?:  =(+(~(epoch-counter get:page:t pag)) blocks-per-epoch:t)
      ::  last block of an epoch means update to target
      %-  ~(put h-by targets.c)
      :-  ~(digest get:page:t pag)
      (compute-target ~(digest get:page:t pag) ~(target get:page:t pag))
    ?:  =(~(height get:page:t pag) *page-number:t)  ::  genesis block
      %-  ~(put h-by targets.c)
      [~(digest get:page:t pag) ~(target get:page:t pag)]
    ::  target remains the same throughout an epoch
    %-  ~(put h-by targets.c)
    :-  ~(digest get:page:t pag)
    (~(got h-by targets.c) ~(parent get:page:t pag))
  ::  note we do not update heaviest-block here, since that is conditional
  ::  and the effects emitted depend on whether we do it.
  ?:  (~(has h-by pending-blocks.c) ~(digest get:page:t pag))
    (accept-pending-block ~(digest get:page:t pag))
  (accept-block pag)
::
::  +validate-page-without-txs-da: helper for urbit time
++  validate-page-without-txs-da
  ~/  %validate-page-without-txs-da
  |=  [pag=page:t now=@da]
  (validate-page-without-txs pag (time-in-secs:page:t now))
::
::  +validate-page-without-txs: with parent, without raw-txs
::
::    performs every check that can be done on a page when you
::    know its parent, except for validating the powork or digest,
::    but don't have all of the raw-txs. not to be performed on
::    genesis block, which has its own check. this check should
::    be performed before adding a block to pending state.
++  validate-page-without-txs
  ~/  %validate-page-without-txs
  |=  [pag=page:t now-secs=@]
  ^-  (reason:dk ~)
  =/  page-pow  ~(pow get:page:t pag)
  =/  version-check=?
    ?~  page-pow
      ?:(check-pow-flag:t %.n %.y)
    ?&  ?!((legacy-v4-proof-artifact u.page-pow))
        (pow-artifact-shape-valid u.page-pow)
        %+  proof-version-valid-at-height
          (pow-artifact-to-proof-version u.page-pow)
        ~(height get:page:t pag)
    ==
  ?.  version-check
    ~&  :*  %expected-vs-actual
            (height-to-proof-version ~(height get:page:t pag))
            page-pow
        ==
    [%.n %proof-version-invalid]
  ?.  (coinbase-version-valid-at-height pag)
    [%.n %coinbase-version-height-mismatch]
  =/  ai-target-valid=?
    ?~  page-pow
      %.y
    ?:  ?=([%ai-pow *] u.page-pow)
      %+  lte  (merge:bignum:t ~(target get:page:t pag))
      max-ai-target-atom:t
    %.y
  ?.  ai-target-valid
    [%.n %ai-pow-target-outside-minable-domain]
  =/  par=page:t  (to-page-no-pow:local-page:t (~(got h-by blocks.c) ~(parent get:page:t pag)))
  ::  this is already checked in +heard-block but is done here again
  ::  to avoid a footgun
  ?.  (check-digest:page:t pag)
    [%.n %page-digest-invalid-2]
  ::
  =/  check-epoch-counter=?
    ?&  (lth ~(epoch-counter get:page:t pag) blocks-per-epoch:t)
      ?|  ?&  =(0 ~(epoch-counter get:page:t pag))
              ::  epoch-counter is zero-indexed so we decrement
              =(~(epoch-counter get:page:t par) (dec blocks-per-epoch:t))
          ==  :: start of an epoch
          ::  counter is one greater than its parent's counter.
          =(~(epoch-counter get:page:t pag) +(~(epoch-counter get:page:t par)))
      ==
    ==
  ?.  check-epoch-counter
    [%.n %page-epoch-invalid]
  ::
  =/  check-pow-hash=?
    =/  pow  (need ~(pow get:page:t pag))
    ?:  ?=([%ai-pow *] pow)
      ::  Defer the AI-PoW work-meets-target check to +check-pow, whose
      ::  `%ai-pow` branch runs `++ai-pow-verify` (the recursive-certificate
      ::  jet), which binds the certificate to `(block-commitment .. target)`
      ::  and so subsumes this cheap target gate. Deferral is sound: this arm
      ::  (+validate-page-without-txs) doc-excludes "validating the powork",
      ::  and its sole caller +heard-block runs +check-pow immediately after,
      ::  admitting a block to consensus state ONLY once BOTH pass. Returning
      ::  %.n here would instead reject every %ai-pow block, valid included.
      %.y
    =/  prf=(unit proof:sp)  ((soft proof:sp) pow)
    ?~  prf
      %.n
    %-  check-target:mine
    :_  ~(target get:page:t pag)
    (proof-to-pow:t u.prf)
  ?.  check-pow-hash
    [%.n %pow-target-check-failed]
  ::
  =/  check-timestamp=?
    ?&  %+  gte  ~(timestamp get:page:t pag)
        (~(got h-by min-timestamps.c) ~(parent get:page:t pag))
      ::
        (lte ~(timestamp get:page:t pag) (add now-secs max-future-timestamp:t))
    ==
  ?.  check-timestamp
    [%.n %page-timestamp-invalid]
  ::
  ::  check height
  ?.  =(~(height get:page:t pag) +(~(height get:page:t par)))
    [%.n %page-height-invalid]
  ::
  ::  Check target by proven puzzle type. Both ASERT functions receive the
  ::  immediate parent and read only their own branch-local puzzle lineage.
  =/  expected-target
    ?:  (post-asert-activation:t ~(height get:page:t pag))
      =/  block-puzzle-type=?(%dumb-zkpow %ai-pow)
        =/  pow-unit  ~(pow get:page:t pag)
        ?~  pow-unit  %dumb-zkpow
        (version-to-puzzle-type (pow-artifact-to-proof-version u.pow-unit))
      ?:  =(%dumb-zkpow block-puzzle-type)
        (compute-target-zk-asert ~(height get:page:t pag) ~(parent get:page:t pag))
      (compute-target-ai-asert ~(height get:page:t pag) ~(parent get:page:t pag))
    (~(got h-by targets.c) ~(parent get:page:t pag))
  ?.  =(~(target get:page:t pag) expected-target)
    [%.n %page-target-invalid]
  ::
  ::  check if digest matches checkpointed history, skip check if fakenet
  ?~  genesis-seal.c
    ~>  %slog.[1 'validate-page-without-txs: Fatal error: Genesis seal not set!']
    [%.n %genesis-seal-not-set]
  ?.  %-  checkpoint-digest-valid
      [~(height get:page:t pag) ~(digest get:page:t pag) genesis-seal.c]
    ~>  %slog.[1 'validate-page-without-txs: Checkpoint match failed']
    [%.n %checkpoint-match-failed]
  ::
  =/  check-heaviness=?
    .=  ~(accumulated-work get:page:t pag)
    %-  chunk:bignum:t
    %+  add
      (merge:bignum:t ~(accumulated-work get:page:t par))
    (merge:bignum:t (block-compute-work pag))
  ?.  check-heaviness
    [%.n %page-heaviness-invalid]
  ::
  =/  check-based-coinbase-split=?
    (based:coinbase-split:t ~(coinbase get:page:t pag))
  ?.  check-based-coinbase-split
    [%.n %coinbase-split-not-based]
  =/  check-msg-length=?
    (lth (lent ~(msg get:page:t pag)) 20)
  ?.  check-msg-length
    [%.n %msg-too-large]
  =/  check-msg-valid=?
    (validate:page-msg:t ~(msg get:page:t pag))
  ?.  check-msg-valid
    [%.n %msg-not-valid]
  ::
  [%.y ~]
::
::  +validate-page-with-txs: to be run after all txs gathered
::
::    note that this does _not_ repeat earlier validation steps,
::    namely that done by +validate-page-withouts-txs and checking
::    the powork. it returns ~ if any of the checks fail, and
::    a $tx-acc otherwise, which is the datum needed to add the
::    page to consensus state.
++  validate-page-with-txs
  ~/  %validate-page-with-txs
  |=  pag=page:t
  ^-  (reason:dk tx-acc:t)
  ::  Pending pages can survive a software upgrade after their header was
  ::  checked.  Repeat the cheap height/version gate before accepting one so a
  ::  pre-Zoe %2 page at the %3 activation height cannot become valid merely
  ::  because its final transaction arrived after restart.
  =/  page-pow  ~(pow get:page:t pag)
  =/  version-check=?
    ?~  page-pow
      ?:(check-pow-flag:t %.n %.y)
    ?&  ?!((legacy-v4-proof-artifact u.page-pow))
        (pow-artifact-shape-valid u.page-pow)
        %+  proof-version-valid-at-height
          (pow-artifact-to-proof-version u.page-pow)
        ~(height get:page:t pag)
    ==
  ?.  version-check
    [%.n %proof-version-invalid]
  ?.  (coinbase-version-valid-at-height pag)
    [%.n %coinbase-version-height-mismatch]
  =/  digest-b58=cord  (to-b58:hash:t ~(digest get:page:t pag))
  ?.  (check-size pag)
    ~>  %slog.[1 (cat 3 'validate-page-with-txs: Block too large: ' digest-b58)]
    [%.n %block-too-large]
  =/  tx-id-list=(list tx-id:t)
    ~(tap z-in ~(tx-ids get:page:t pag))
  =/  raw-tx-list=(list (unit raw-tx:t))
    (turn tx-id-list |=(=tx-id:t (get-raw-tx tx-id)))
  :: initialize balance transfer accumulator with parent block's balance
  =/  acc=tx-acc:t
    %+  new:tx-acc:t
      (~(get h-by balance.c) ~(parent get:page:t pag))
    ~(height get:page:t pag)
  ::
  ::  test to see that the input notes for all transactions
  ::  exist in the parent block's balance, that they are not
  ::  over- or underspent, and that the resulting
  ::  output notes are valid as well. a lot is going
  ::  on here - this is a load-bearing chunk of code in the
  ::  transaction engine.
  ::
  =/  balance-transfer=(unit tx-acc:t)
    |-
    ?~  raw-tx-list
      (some acc)
    ?~  i.raw-tx-list
      $(raw-tx-list t.raw-tx-list)
    =/  proc-res=(unit (reason:dk tx-acc:t))
      (mole |.((process:tx-acc:t acc u.i.raw-tx-list)))
    ?~  proc-res
      =/  tx-id-b58=cord  (to-b58:hash:t ~(id get:raw-tx:t u.i.raw-tx-list))
      ~>  %slog.[1 (cat 3 'validate-page-with-txs: tx crashed during processing: ' tx-id-b58)]
      ~
    =/  new-acc=(reason:dk tx-acc:t)  u.proc-res
    ?.  ?=(%.y -.new-acc)
      =/  tx-id-b58=cord  (to-b58:hash:t ~(id get:raw-tx:t u.i.raw-tx-list))
      ~>  %slog.[1 (cat 3 'validate-page-with-txs: tx failed: ' tx-id-b58)]
      ~>  %slog.[1 (cat 3 'reason: ' +.new-acc)]
      ~  :: tx failed to process
    $(acc +.new-acc, raw-tx-list t.raw-tx-list)
  ::
  ?~  balance-transfer
    ::  balance transfer failed
    ~>  %slog.[1 (cat 3 'validate-page-with-txs: Block invalid: ' digest-b58)]
    [%.n %balance-transfer-failed]
  ::
  ::  check that the coinbase split adds up to emission+fees
  =/  cb=coinbase-split:t  ~(coinbase get:page:t pag)
  =/  total-split=coins:t
    ?-  -.cb
      %0  %+  roll  ~(val z-by +.cb)
          |=([c=coins:t s=coins:t] (add c s))
      %1  %+  roll  ~(val z-by +.cb)
          |=([c=coins:t s=coins:t] (add c s))
    ==
  =/  emission=coins:t
    (emission-calc:coinbase:t ~(height get:page:t pag))
  =/  emission-and-fees=coins:t  (add emission fees.u.balance-transfer)
  ?.  =(emission-and-fees total-split)
    [%.n %improper-split]
  ::
  ::  Phase-gated v1 coinbase entry count. The +based:coinbase-split:v1
  ::  parser allows up to `max-coinbase-split + 1` entries for the
  ::  post-activation fund slot. Pre-activation v1 blocks
  ::  (v1-phase <= height < zk-asert-phase) carry no fund slot and
  ::  cap at `max-coinbase-split` entries, matching the legacy v0 rule.
  =/  height=page-number:t  ~(height get:page:t pag)
  ?:  ?&  ?=([%1 *] cb)
          (pre-asert-activation:t height)
          (gth ~(wyt z-by +.cb) max-coinbase-split.blockchain-constants)
      ==
    [%.n %coinbase-split-pre-activation-too-many]
  ::
  ::  Post-activation (014-aletheia): coinbase must split 80/20 between
  ::  the miner and the consensus-known protocol fund address.
  ?:  (post-asert-activation:t height)
    ?.  (check-fund-split cb emission)
      [%.n %improper-fund-split]
    ~>  %slog.[0 (cat 3 'validate-page-with-txs: Block validated: ' digest-b58)]
    [%.y u.balance-transfer]
  ~>  %slog.[0 (cat 3 'validate-page-with-txs: Block validated: ' digest-b58)]
  [%.y u.balance-transfer]
::
::  +update-heaviest: set new heaviest block if it is so
++  update-heaviest
  ~/  %update-heaviest
  |=  pag=page:t
  ^-  consensus-state:dk
  =/  digest-b58=cord  (to-b58:hash:t ~(digest get:page:t pag))
  ?:  =(~ heaviest-block.c)
    :: if we have no heaviest block, this must be genesis block.
    ~|  "update-heaviest: Received non-genesis block before genesis block"
    ?>  =(*page-number:t ~(height get:page:t pag))
    c(heaviest-block (some ~(digest get:page:t pag)))
  ::  > rather than >= since we take the first heaviest block we've heard
  ?:  %+  compare-heaviness:page:t  pag
      (~(got h-by blocks.c) (need heaviest-block.c))
    c(heaviest-block (some ~(digest get:page:t pag)))
  c
::
::  +check-fund-split: validate that a post-asert-activation coinbase pays
::  the consensus-known fund address exactly floor(emission/5) atoms.
::
::    The total-split-equals-(emission+fees) check has already passed
::    by the time this is called (see line ~515 above), and ++based on
::    the v1 coinbase-split caps total entries at max-coinbase-split+1.
::    So we only need to verify that:
::      (a) the split is v1 (post-asert-activation = post-v1-phase),
::      (b) the protocol-fund-address slot exists,
::      (c) that slot's coins equal exactly floor(emission/5).
::    The miner side is then `emission - fund-coins + fees`,
::    distributed across however many miner outputs the miner chose
::    (1 or 2; partner mode supported per 014-aletheia).
::
::    Post-cap special case (height > tail-end): when emission == 0 the
::    expected fund share is 0, but +based:coinbase-split:v1 rejects
::    zero-coin entries — so the only valid representation is fund-slot
::    *absent*, with all fees flowing to miner-side outputs.
++  check-fund-split
  ~/  %check-fund-split
  |=  [cb=coinbase-split:t emission=coins:t]
  ^-  ?
  ?.  ?=([%1 *] cb)  %.n
  =/  expected-fund-coins=coins:t  (div emission 5)
  =/  fund-coins=(unit coins:t)
    (~(get z-by +.cb) protocol-fund-address:t)
  ?:  =(0 expected-fund-coins)
    =(~ fund-coins)
  ?~  fund-coins  %.n
  =(u.fund-coins expected-fund-coins)
::
::  +get-elders: get list of ancestor block IDs up to 24 deep
::  (ordered newest->oldest)
++  get-elders
  ~/  %get-elders
  |=  [d=derived-state:dk bid=block-id:t]
  ^-  (unit [page-number:t (list block-id:t)])
  =/  block  (~(get h-by blocks.c) bid)
  ?~  block
    ~
  =/  unit-height=(unit page-number:t)
    ?~  heaviest-block.c  `0
    =/  heaviest-block  (~(get h-by blocks.c) u.heaviest-block.c)
    ?~  heaviest-block  ~
    `(min ~(height get:local-page:t u.heaviest-block) ~(height get:local-page:t u.block))
  ?~  unit-height  ~
  =/  height  u.unit-height
  =/  bid-at-height=(unit block-id:t)  (~(get z-by heaviest-chain.d) height)
  ?~  bid-at-height  ~
  =/  ids=(list block-id:t)  [u.bid-at-height ~]
  =/  count  1
  |-
  ?:  =(height *page-number:t)  `[height (flop ids)] :: genesis block
  ?:  =(24 count)  `[height (flop ids)] :: 24 blocks
  =/  prev-height=page-number:t  (dec height)
  =/  prev-id=(unit block-id:t)  (~(get z-by heaviest-chain.d) prev-height)
  ?~  prev-id
    ::  if prev-id is null, something is wrong
    ~
  $(height prev-height, ids [u.prev-id ids], count +(count))
::
::  +update-min-timestamps: store the global median-time-past for a new block,
::  keyed by its digest. The candidate's timestamp is included first, followed
::  by up to `min-past-blocks - 1` immediate ancestors regardless of puzzle.
::  Both puzzles share this clock; their independent ASERT behavior comes from
::  branch-local puzzle counts and heads. Genesis terminates the ancestry walk.
::
++  update-min-timestamps
  ~/  %update-min-timestamps
  |=  [now=@da pag=page:t]
  ^-  (h-map block-id:t @)
  ::  Median-time-past is a global chain safety rule, independent of puzzle.
  ::  Puzzle ASERT separation comes from branch-local per-puzzle block counts
  ::  and heads; changing MTP by puzzle would weaken cross-puzzle time-warp
  ::  resistance and make timestamp validity depend on the parent puzzle type.
  =/  min-timestamp=@
    =/  prev-timestamps=(list @)  [~(timestamp get:page:t pag) ~]
    =/  collected=@  1
    =/  cur-bid=block-id:t  ~(parent get:page:t pag)
    =/  cur-height=@  ~(height get:page:t pag)
    |-
    ?:  =(collected min-past-blocks:t)
      (median:t prev-timestamps)
    ?:  =(*page-number:t cur-height)
      (median:t prev-timestamps)
    =/  cur=local-page:t  (~(got h-by blocks.c) cur-bid)
    =/  next-timestamps  [~(timestamp get:local-page:t cur) prev-timestamps]
    ?:  =(*page-number:t ~(height get:local-page:t cur))
      (median:t next-timestamps)
    =.  cur-height  ~(height get:local-page:t cur)
    $(collected +(collected), cur-bid ~(parent get:local-page:t cur), prev-timestamps next-timestamps)
  (~(put h-by min-timestamps.c) ~(digest get:page:t pag) min-timestamp)
::
::::  pending block and tx functionality
::
::
::  Accept a block which has been fully validated and is not pending
++  accept-block
  ~/  %accept-block
  |=  pag=page:t
  ^-  consensus-state:dk
  ?<  (~(has h-by blocks.c) ~(digest get:page:t pag))
  ?<  (~(has h-by pending-blocks.c) ~(digest get:page:t pag))
  =.  blocks.c  (~(put h-by blocks.c) ~(digest get:page:t pag) (to-local-page:page:t pag))
  ::  Persist proof versions for post-activation blocks, where height alone no
  ::  longer identifies the puzzle. Pre-activation versions remain derivable.
  =?  block-versions.c
      (gte ~(height get:page:t pag) ai-pow-activation-height.blockchain-constants)
    %+  ~(put h-by block-versions.c)
      ~(digest get:page:t pag)
    (pow-artifact-to-proof-version (need ~(pow get:page:t pag)))
  %-  ~(rep z-in ~(tx-ids get:page:t pag))
  |=  [=tx-id:t c=_c]
  =.  blocks-needed-by.c  (~(put h-ju blocks-needed-by.c) tx-id ~(digest get:page:t pag))
  =.  excluded-txs.c  (~(del h-in excluded-txs.c) tx-id)
  c
::
::  add a block which is waiting on transactions to pending state.
::  If we have all transactions, a null set will be returned and
::  state will not be changed
++  add-pending-block
  ~/  %add-pending-block
  |=  pag=page:t
  ^-  [(list tx-id:t) consensus-state:dk]
  ?<  (~(has h-by blocks.c) ~(digest get:page:t pag))
  ?<  (~(has h-by pending-blocks.c) ~(digest get:page:t pag))
  =/  needed=(h-set tx-id:t)
    %-  ~(rep z-in ~(tx-ids get:page:t pag))
    |=  [=tx-id:t needed=(h-set tx-id:t)]
    ?.  (~(has h-by raw-txs.c) tx-id)
      (~(put h-in needed) tx-id)
    needed
  ?:  =(*(h-set tx-id:t) needed)
    [~ c] :: not missing any transactions
  =.  pending-blocks.c  (~(put h-by pending-blocks.c) ~(digest get:page:t pag) [pag get-cur-height])
  =.  c
    %-  ~(rep z-in ~(tx-ids get:page:t pag))
    |=  [=tx-id:t c=_c]
    =.  blocks-needed-by.c  (~(put h-ju blocks-needed-by.c) tx-id ~(digest get:page:t pag))
    =.  excluded-txs.c  (~(del h-in excluded-txs.c) tx-id)
    c
  [~(tap h-in needed) c]
::
::  +has-malleable-noncanonical: return %.y if a v1 transaction carries
::  unhashed, un-signed payload fields (non-null output-source on a
::  signature-free spend, or axis != 1 on a fund-note stub LMP). Used strictly
::  as O(N) mempool admission policy so non-canonical variants never enter
::  excluded-txs / seen_txs while pending-block sync stays 100% consensus-valid.
++  has-malleable-noncanonical
  |=  raw=raw-tx:t
  ^-  ?
  ?^  -.raw
    %.n
  %+  lien  ~(tap z-by spends.raw)
  |=  [nam=nname:t sp=spend:v1:t]
  ^-  ?
  ?-  -.sp
      %0
    ?&  ?=(@ signature.+.sp)
        %+  lien  ~(tap z-in seeds.+.sp)
        |=(s=seed:v1:t ?=(^ output-source.s))
    ==
  ::
      %1
    =/  sen=spend-1:v1:t  +.sp
    =/  unsigned-pinned=?
      ?&  ?=(@ pkh.witness.sen)
          %+  lien  ~(tap z-in seeds.sen)
          |=(s=seed:v1:t ?=(^ output-source.s))
      ==
    =/  noncanon-fund-stub=?
      =/  proof=lock-merkle-proof:t  lmp.witness.sen
      ?@  -.proof  %.n
      ?&  =(-.nam fund-note-firstname:t)
          !=(1 axis.proof)
      ==
    |(unsigned-pinned noncanon-fund-stub)
  ==
::
::  +in-accepted-block: %.y if any accepted block in blocks.c currently claims tx-id.
++  in-accepted-block
  |=  =tx-id:t
  ^-  ?
  %-  ~(any h-in (~(get h-ju blocks-needed-by.c) tx-id))
  |=  bid=block-id:t
  (~(has h-by blocks.c) bid)
::
::  +mempool-admissible: verify that a raw-tx released from a rejected pending
::  block satisfies current mempool admission rules before entering excluded-txs.
++  mempool-admissible
  |=  raw=raw-tx:t
  ^-  ?
  ?~  heaviest-block.c  %.n
  =/  cand-height=page-number:t  +(get-cur-height)
  =/  v0-valid=?
    ?^  -.raw
      (lth cand-height v1-phase.blockchain-constants)
    %.y
  ?.  v0-valid  %.n
  ?:  (has-malleable-noncanonical raw)  %.n
  ?.  (inputs-in-heaviest-balance raw)  %.n
  =/  =tx-id:t  ~(id get:raw-tx:t raw)
  =/  has-conflict=?
    %-  ~(any z-in ~(input-names get:raw-tx:t raw))
    |=  =nname:t
    !=(*(h-set tx-id:t) (~(del h-in (~(get h-ju spent-by.c) nname)) tx-id))
  ?:  has-conflict  %.n
  ?^  -.raw  %.y
  =/  fee-valid=?
    %+  fall
      (mole |.((meets-min-fee:spends:t [spends.raw cand-height])))
    %.n
  ?.  fee-valid  %.n
  %+  fall
    %-  mole
    |.
    =/  ctx-valid=(reason:t ~)
      %-  validate-with-context:spends:t
      :*  get-cur-balance
          spends.raw
          cand-height
          max-size.data.blockchain-constants
          bythos-phase.blockchain-constants
      ==
    ?=(%.y -.ctx-valid)
  %.n
::
::  reject a pending block
++  reject-pending-block
  ~/  %reject-pending-block
  |=  =block-id:t
  ^-  consensus-state:dk
  ::  block must be pending
  ?<  (~(has h-by blocks.c) block-id)
  ?.  (~(has h-by pending-blocks.c) block-id)
    c
  =/  pag  page:(~(got h-by pending-blocks.c) block-id)
  =.  c
    %-  ~(rep z-in ~(tx-ids get:page:t pag))
    |=  [=tx-id:t c=_c]
    =.  ^c  c
    =.  blocks-needed-by.c  (~(del h-ju blocks-needed-by.c) tx-id ~(digest get:page:t pag))
    ?.  ?&  ?!((~(has h-by blocks-needed-by.c) tx-id))  ::  not in blocks-needed-by
            (~(has h-by raw-txs.c) tx-id)               ::  but in raw-txs
        ==
      c
    =/  raw=raw-tx:t  raw-tx:(~(got h-by raw-txs.c) tx-id)
    ?:  (mempool-admissible raw)
      =.  excluded-txs.c  (~(put h-in excluded-txs.c) tx-id)
      c
    ::  Transaction bypassed mempool filters solely because a pending block
    ::  needed it; evict immediately instead of pinning its inputs in spent-by.
    =.  raw-txs.c  (~(del h-by raw-txs.c) tx-id)
    =.  spent-by.c
      %-  ~(rep z-in ~(input-names get:raw-tx:t raw))
      |=  [=nname:t sb=_spent-by.c]
      (~(del h-ju sb) nname tx-id)
    c
  =.  pending-blocks.c  (~(del h-by pending-blocks.c) ~(digest get:page:t pag))
  c
::
::  Discard pending headers on load so each receives fresh admission.
::  +reject-pending-block releases dependencies and returns retained raw txs to
::  the mempool without touching accepted blocks or their transaction claims.
++  discard-pending-blocks
  ^-  consensus-state:dk
  =/  pending=(list block-id:t)  ~(tap h-in ~(key h-by pending-blocks.c))
  %+  roll  pending
  |=  [bid=block-id:t current=_c]
  =.  c  current
  (reject-pending-block bid)
::
::  missing transaction ids from pending blocks
++  missing-tx-ids
  ^-  (list tx-id:t)
  %~  tap  h-in
  ^-  (h-set tx-id:t)
  %-  ~(rep h-by pending-blocks.c)
  |=  [[block-id:t pag=page:t *] all=(h-set tx-id:t)]
  ^-  (h-set tx-id:t)
  %-  ~(rep z-in ~(tx-ids get:page:t pag))
  |=  [=tx-id:t all=_all]
  ?.  (~(has h-by raw-txs.c) tx-id)
    (~(put h-in all) tx-id)
  all
::
::  move a block from pending-blocks to blocks
++  accept-pending-block
  ~/  %accept-pending-block
  |=  =block-id:t
  ^-  consensus-state:dk
  ::  block must be pending
  ?<  (~(has h-by blocks.c) block-id)
  =/  pag  page:(~(got h-by pending-blocks.c) block-id)
  =.  pending-blocks.c  (~(del h-by pending-blocks.c) ~(digest get:page:t pag))
  =.  blocks.c  (~(put h-by blocks.c) block-id (to-local-page:page:t pag))
  ::  Persist proof versions for post-activation blocks exactly as
  ::  +accept-block does: since AI-PoW activation height alone no longer
  ::  identifies the puzzle, and this is the only road from
  ::  `.pending-blocks` to `.blocks`, a promoted block must carry the
  ::  same `block-versions` entry the direct path writes — or
  ::  +block-id-to-proof-version falls back to the height-derived legacy
  ::  version and misclassifies the block.
  =?  block-versions.c
      (gte ~(height get:page:t pag) ai-pow-activation-height.blockchain-constants)
    %+  ~(put h-by block-versions.c)
      block-id
    (pow-artifact-to-proof-version (need ~(pow get:page:t pag)))
  c
::
::  list of pending blocks which are lower than the minimum retention height
++  dropable-pending-blocks
  ~/  %dropable-pending-blocks
  |=  retain=(unit @)
  ^-  (list block-id:t)
  ?~  retain
    ~
  ?~  heaviest-block.c  ~
  =/  height  ~(height get:local-page:t (~(got h-by blocks.c) u.heaviest-block.c))
  ?:  (lth height u.retain)
    ~
  =/  min-height  (sub height u.retain)
  %-  ~(rep h-by pending-blocks.c)
  |=  [[=block-id:t =page:t heard-at=@] dropable=(list block-id:t)]
  ?:  (lte heard-at min-height)
    [block-id dropable]
  dropable
::
::  drop all dropable blocks
++  drop-dropable-blocks
  ~/  %drop-dropable-blocks
  |=  retain=(unit @)
  %+  roll  (dropable-pending-blocks retain)
  |=  [=block-id:t con=_c]
  =.  c  con
  (reject-pending-block block-id)
::
::  Orphaned blocks: a block that is in .blocks (fully validated and accepted)
::  but is not the block the heaviest chain holds at its height.
::
::  Accepted blocks retain transaction claims in blocks-needed-by. Releasing
::  an orphan's last claim returns retained transactions to excluded-txs;
::  claims held by other blocks remain effective.
::
::  +release-orphaned-branch below is the release path. It runs on every reorg
::  and walks ONLY the abandoned branch (O(reorg depth)), so no event ever pays
::  for the size of the chain.
::
::  NOTE: this frees the transactions, but deliberately does NOT delete the
::  orphaned block itself -- .blocks / .balance / .txs still hold it, exactly as
::  they always have. Reclaiming that memory would mean deleting a block only
::  once no plausible reorg can restore it (~14 days), and so remembering WHICH
::  blocks were orphaned and WHEN. There is nowhere to keep that: .blocks is
::  keyed by block-id with no height or orphaned-at index, so finding those
::  blocks later would mean walking every block inside an event -- which we will
::  not do at any cadence. Doing it properly needs a new index in consensus
::  state; until then the memory is left alone rather than paid for with a
::  chain-sized walk.
::
::  +release-orphan-claims: give a block's txs back to the mempool.
::
::    INVARIANT (types.hoon): every key of .raw-txs is in EXACTLY ONE of
::    .blocks-needed-by / .excluded-txs. So a tx that no block claims any more,
::    and that we still hold, MUST go back into excluded-txs -- the same restore
::    +reject-pending-block performs. A tx also carried by another block (the
::    common reorg case, where the winning block includes the very same tx)
::    keeps that block's claim and correctly stays out of the mempool.
++  release-orphan-claims
  ~/  %release-orphan-claims
  |=  =block-id:t
  ^-  consensus-state:dk
  =/  lp  (~(get h-by blocks.c) block-id)
  ?~  lp  c
  =/  pag=page:t  (to-page:local-page:t u.lp)
  =/  cur-height=page-number:t  get-cur-height
  %-  ~(rep z-in ~(tx-ids get:page:t pag))
  |=  [=tx-id:t c=_c]
  =.  ^c  c
  =.  blocks-needed-by.c  (~(del h-ju blocks-needed-by.c) tx-id block-id)
  ::  another block still carries it: it stays claimed, and out of the mempool
  ?:  (~(has h-by blocks-needed-by.c) tx-id)  c
  ::  we no longer hold the tx, so there is nothing to give back
  ?.  (~(has h-by raw-txs.c) tx-id)  c
  ::  Refresh heard-at. The tx was first heard before the block that carried it
  ::  was mined, so a deep reorg can return it with an already-expired original
  ::  lease. Giving it the current height restores it with a full retention
  ::  window, so it is re-gossiped and re-offered to the miner. It gets this
  ::  lease once: it is now in excluded-txs, so no later release can refresh it
  ::  again, and it ages out normally if it stays unmined.
  =/  [=raw-tx:t heard-at=@]  (~(got h-by raw-txs.c) tx-id)
  ?:  (has-malleable-noncanonical raw-tx)
    =.  raw-txs.c  (~(del h-by raw-txs.c) tx-id)
    =.  excluded-txs.c  (~(del h-in excluded-txs.c) tx-id)
    =.  spent-by.c
      %-  ~(rep z-in ~(input-names get:raw-tx:t raw-tx))
      |=  [=nname:t sb=_spent-by.c]
      (~(del h-ju sb) nname tx-id)
    c
  =.  raw-txs.c  (~(put h-by raw-txs.c) tx-id [raw-tx cur-height])
  =.  excluded-txs.c  (~(put h-in excluded-txs.c) tx-id)
  c
::
::  +release-orphaned-branch: on a reorg, hand back the txs of every block on
::  the branch we just abandoned.
::
::    Walks parents from the OLD heaviest block until it reaches a block the
::    (already updated) heaviest chain agrees with -- the common ancestor. That
::    is O(reorg depth), not O(chain), so no event ever pays for the size of the
::    chain, and it needs no extra state. The orphaned blocks themselves stay in
::    .blocks, exactly as they always have, so a chain that later reorgs back
::    onto this branch is unaffected.
++  release-orphaned-branch
  ~/  %release-orphaned-branch
  |=  [old-heavy=block-id:t heaviest-chain=(z-map page-number:t block-id:t)]
  ^-  consensus-state:dk
  ::  loop-invariant: the release mutates .c but not .heaviest-block or .blocks
  =/  tip-height=page-number:t  get-cur-height
  ::  .heaviest-chain must already describe the tip in .c. Absence above the tip
  ::  is read below as proof of an orphan, which holds only for an index +update
  ::  has revised and pruned for this tip; an index still describing the chain we
  ::  just left names old-heavy at its own height, and the walk stops on the spot
  ::  having released nothing.
  ~|  %release-orphaned-branch-stale-heaviest-chain
  ?>  =(`(need heaviest-block.c) (~(get z-by heaviest-chain) tip-height))
  =/  cur=block-id:t  old-heavy
  |-
  ^-  consensus-state:dk
  =/  lp  (~(get h-by blocks.c) cur)
  ::  ran off the end of what we know: nothing further to release
  ?~  lp  c
  =/  block-height=page-number:t  ~(height get:local-page:t u.lp)
  =/  canonical=(unit block-id:t)  (~(get z-by heaviest-chain) block-height)
  ::  reached the common ancestor: this block is on the new chain too
  ?:  &(?=(^ canonical) =(u.canonical cur))  c
  ::  heaviest-chain's keys are exactly 0..tip (+prune-above), so absence above
  ::  the tip proves this block is not on the heaviest chain. At or below the
  ::  tip absence proves nothing: stop rather than release a tx that is really
  ::  mined.
  ?:  &(?=(~ canonical) !(gth block-height tip-height))  c
  ::  orphaned: release its txs, then continue up the abandoned branch
  =.  c  (release-orphan-claims cur)
  =/  parent=block-id:t  ~(parent get:local-page:t u.lp)
  ::  genesis has no parent to walk to
  ?:  =(*page-number:t block-height)  c
  $(cur parent)
::
::  +reclaim-canonical-claims: restore transaction claims and any GC-evicted
::  raw-txs for a block that just returned to the canonical chain on a reorg.
++  reclaim-canonical-claims
  ~/  %reclaim-canonical-claims
  |=  =block-id:t
  ^-  consensus-state:dk
  =/  lp=(unit local-page:t)  (~(get h-by blocks.c) block-id)
  ?~  lp  c
  =/  pag=page:t  (to-page-no-pow:local-page:t u.lp)
  =/  cur-height=page-number:t  get-cur-height
  %-  ~(rep z-in ~(tx-ids get:page:t pag))
  |=  [=tx-id:t c=_c]
  =.  ^c  c
  ?:  (~(has h-by raw-txs.c) tx-id)
    =.  blocks-needed-by.c  (~(put h-ju blocks-needed-by.c) tx-id block-id)
    =.  excluded-txs.c  (~(del h-in excluded-txs.c) tx-id)
    c
  =/  stored=(unit tx:t)  (~(get h-bi txs.c) block-id tx-id)
  ?~  stored  c
  =/  raw=raw-tx:t
    ?-  -.u.stored
      %0  raw-tx.u.stored
      %1  raw-tx.u.stored
    ==
  =.  raw-txs.c  (~(put h-by raw-txs.c) tx-id [raw cur-height])
  =.  blocks-needed-by.c  (~(put h-ju blocks-needed-by.c) tx-id block-id)
  =.  excluded-txs.c  (~(del h-in excluded-txs.c) tx-id)
  =.  spent-by.c
    %-  ~(rep z-in ~(input-names get:raw-tx:t raw))
    |=  [=nname:t sb=_spent-by.c]
    (~(put h-ju sb) nname tx-id)
  c
::
::  +reclaim-canonical-branch: on reorg, walk the newly canonical segment from
::  heaviest-block down to its common ancestor with old-heavy (O(reorg depth))
::  and restore transaction claims and any GC-evicted raw-tx records before GC.
++  reclaim-canonical-branch
  ~/  %reclaim-canonical-branch
  |=  old-heavy=block-id:t
  ^-  consensus-state:dk
  ?:  =(~ heaviest-block.c)  c
  =/  cur-new=block-id:t  (need heaviest-block.c)
  =/  cur-old=block-id:t  old-heavy
  =|  to-reclaim=(list block-id:t)
  =/  branch=(list block-id:t)
    |-  ^-  (list block-id:t)
    ?:  =(cur-new cur-old)  to-reclaim
    =/  lp-new=(unit local-page:t)  (~(get h-by blocks.c) cur-new)
    =/  lp-old=(unit local-page:t)  (~(get h-by blocks.c) cur-old)
    ?~  lp-new  to-reclaim
    ?~  lp-old  [cur-new to-reclaim]
    =/  h-new=page-number:t  ~(height get:local-page:t u.lp-new)
    =/  h-old=page-number:t  ~(height get:local-page:t u.lp-old)
    ?:  (gth h-new h-old)
      ?:  =(*page-number:t h-new)  [cur-new to-reclaim]
      $(cur-new ~(parent get:local-page:t u.lp-new), to-reclaim [cur-new to-reclaim])
    ?:  (gth h-old h-new)
      ?:  =(*page-number:t h-old)  to-reclaim
      $(cur-old ~(parent get:local-page:t u.lp-old))
    ?:  =(*page-number:t h-new)  to-reclaim
    %=  $
      cur-new     ~(parent get:local-page:t u.lp-new)
      cur-old     ~(parent get:local-page:t u.lp-old)
      to-reclaim  [cur-new to-reclaim]
    ==
  %+  roll  branch
  |=  [bid=block-id:t con=_c]
  =.  c  con
  (reclaim-canonical-claims bid)
::
::  +canonical-block-ids: the tip and its ancestors, walked through .blocks.
::  ~ if the walk cannot reach genesis, ie .blocks is missing an ancestor of the
::  tip and no block here can be called orphaned.
::
::    Walks parents rather than reading heaviest-chain.d, which cannot answer
::    this: that index is never pruned above the tip, and heaviness is
::    accumulated-work rather than height, so a reorg onto a shorter heavier
::    chain leaves entries there naming blocks that are now orphans.
::
::    The result is closed under parent by construction. Callers deleting its
::    complement depend on that.
++  canonical-block-ids
  ^-  (unit (h-set block-id:t))
  ?:  =(~ heaviest-block.c)  `*(h-set block-id:t)
  =/  cur=block-id:t  (need heaviest-block.c)
  =|  acc=(h-set block-id:t)
  |-
  ^-  (unit (h-set block-id:t))
  =/  lp  (~(get h-by blocks.c) cur)
  ::  ran off the end of what we know before reaching genesis
  ?~  lp  ~
  =.  acc  (~(put h-in acc) cur)
  ?:  =(*page-number:t ~(height get:local-page:t u.lp))  `acc
  $(cur ~(parent get:local-page:t u.lp))
::
::  +delete-orphan-blocks: drop every map entry keyed by an orphaned block.
::
::    .orphans must be exactly the complement of +canonical-block-ids, so that
::    what remains is closed under parent. .epoch-start reaches back up to
::    blocks-per-epoch and +update-min-timestamps walks parents 11 deep, both
::    with `got`, so any retained block naming a deleted one crashes the kernel
::    as soon as a child of it arrives.
::
::    All per-block maps or none. A partial delete of .balance alone would not crash:
::    +validate-page-with-txs reads balance[parent] with `get`, so the block's
::    children validate against an empty utxo set and are silently rejected.
::    Logos added .block-versions to consensus state and .puzzle-asert-states to
::    derived state, so this arm returns both state components.
::
::    Requires the claims already released (+release-orphan-claims): a block-id
::    left in .blocks-needed-by strands its tx (+apt: %txs-fell-through-cracks),
::    and the release reads .blocks to find the txs.
++  delete-orphan-blocks
  ~/  %delete-orphan-blocks
  |=  orphans=(list block-id:t)
  ^-  [consensus-state:dk derived-state:dk]
  =.  c
    %+  roll  orphans
    |=  [=block-id:t con=_c]
    =.  c  con
    =.  blocks.c          (~(del h-by blocks.c) block-id)
    =.  balance.c         (~(del h-by balance.c) block-id)
    =.  txs.c             (~(del h-by txs.c) block-id)
    =.  min-timestamps.c  (~(del h-by min-timestamps.c) block-id)
    =.  asert-anchor-min-timestamps.c
      (delete-asert-anchor-min-timestamps block-id asert-anchor-min-timestamps.c)
    =.  epoch-start.c     (~(del h-by epoch-start.c) block-id)
    =.  targets.c         (~(del h-by targets.c) block-id)
    c
  ::  Retain proof-version and puzzle-lineage metadata only for blocks remaining
  ::  after deletion. Preserve the values for every retained block, including
  ::  when no orphan block is present.
  =.  block-versions.c
    %-  ~(rep h-by block-versions.c)
    |=  [[=block-id:t version=proof-version:sp] versions=_block-versions.c]
    ?:  (~(has h-by blocks.c) block-id)  versions
    (~(del h-by versions) block-id)
  =.  puzzle-asert-states.d
    %-  ~(rep h-by puzzle-asert-states.d)
    |=  [[=block-id:t state=puzzle-asert-state:dk] states=_puzzle-asert-states.d]
    ?:  (~(has h-by blocks.c) block-id)  states
    (~(del h-by states) block-id)
  [c d]
::
::  +repair-orphaned-claims: BOOT-ONLY. Release the claims of every block that is
::  not on the heaviest chain, then delete those blocks.
::
::    A tx claimed by a block no longer on the heaviest chain is unmineable,
::    un-re-gossiped and un-droppable, with its inputs pinned in spent-by so no
::    replacement can spend those notes. +release-orphaned-branch reaches only
::    the branch a live reorg abandons; this reaches the rest.
::
::    Released txs land in excluded-txs, where the next +garbage-collect applies
::    the spent-input check and drops any the canonical chain has since spent.
::
::    Walks the ancestry, scans .blocks, and sweeps the two proof/puzzle metadata
::    maps. Boot-only for that reason -- an event must never pay for the size of
::    the chain.
++  repair-orphaned-claims
  ^-  [consensus-state:dk derived-state:dk]
  ::  Without a chain, only metadata for missing blocks can need cleanup.
  ::  Tested with `=(~ ...)` rather
  ::  than `?~`: `?~` would narrow .c's type to one whose heaviest-block is known
  ::  non-null, and the roll below seeds its accumulator from `_c` -- so the full
  ::  consensus-state that +release-orphan-claims returns would no longer nest.
  ?:  =(~ heaviest-block.c)
    ~>  %slog.[0 'repair-orphaned-claims: no heaviest block yet, checking block metadata']
    (delete-orphan-blocks ~)
  ::  the release and the delete must classify against one set: a block deleted
  ::  without its claims released strands those txs (+apt:
  ::  %txs-fell-through-cracks).
  ~>  %slog.[0 'repair-orphaned-claims: walking the heaviest chain']
  =/  canonical=(unit (h-set block-id:t))
    ~>  %bout  canonical-block-ids
  ?~  canonical
    ::  Without a complete ancestry set no stored page can safely be called an
    ::  orphan. Returning unchanged would retain stale Zoe parents; resetting
    ::  would discard recoverable state. A failed +load commits neither.
    ~|  'load: Heaviest chain does not reach stored genesis; preserving state and refusing to boot'
    !!
  ~>  %slog.[0 'repair-orphaned-claims: scanning .blocks for orphans']
  =/  mempool-before=@  ~(wyt h-in excluded-txs.c)
  =/  orphans=(list block-id:t)
    ~>  %bout
    %-  ~(rep h-by blocks.c)
    |=  [[=block-id:t lp=local-page:t] orphans=(list block-id:t)]
    ^-  (list block-id:t)
    ?:  (~(has h-in u.canonical) block-id)  orphans
    [block-id orphans]
  =/  log-message
    %^  cat  3
      'repair-orphaned-claims: releasing txs of orphaned blocks: '
    (rsh [3 2] (scot %ui (lent orphans)))
  ~>  %slog.[0 log-message]
  =/  repaired=consensus-state:dk
    ~>  %bout
    %+  roll  orphans
    |=  [=block-id:t con=_c]
    =.  c  con
    (release-orphan-claims block-id)
  =/  release-message
    %^  cat  3
      %^  cat  3
        'repair-orphaned-claims: mempool txs before/after: '
      %^  cat  3
        (rsh [3 2] (scot %ui mempool-before))
      '/'
    (rsh [3 2] (scot %ui ~(wyt h-in excluded-txs.repaired)))
  ~>  %slog.[0 release-message]
  ::  must follow the release, which reads .blocks to find each block's txs
  =.  c  repaired
  ~>  %slog.[0 'repair-orphaned-claims: deleting orphaned blocks']
  ~>  %bout  (delete-orphan-blocks orphans)
::
::  Are the inputs already spent by another transaction we know of?
++  inputs-spent
  ~/  %inputs-spent
  |=  =raw-tx:t
  ^-  ?
  =/  input-names=(h-set nname:t)
    (zh-silt ~(input-names get:raw-tx:t raw-tx))
  %-  ~(any h-in input-names)
  ~(has h-by spent-by.c)
::
::  Is the transaction needed by a block?
++  needed-by-block
  ~/  %needed-by-block
  |=  =tx-id:t
  ^-  ?
  (~(has h-by blocks-needed-by.c) tx-id)
::
::  add an already-validated raw transaction, producing a list of blocks ready to validate
++  add-raw-tx
  ~/  %add-raw-tx
  |=  =raw-tx:t
  ^-  [(list block-id:t) consensus-state:dk]
  =/  =tx-id:t  ~(id get:raw-tx:t raw-tx)
  ?<  (~(has h-by raw-txs.c) tx-id)
  =.  raw-txs.c  (~(put h-by raw-txs.c) tx-id [raw-tx get-cur-height])
  =/  input-names=(z-set nname:t)  ~(input-names get:raw-tx:t raw-tx)
  =.  spent-by.c
    %-  ~(rep z-in input-names)
    |=  [=nname:t sb=_spent-by.c]
    (~(put h-ju sb) nname tx-id)
  =/  bnb  (~(get h-ju blocks-needed-by.c) tx-id)
  ?:  =(*(h-set block-id:t) bnb)
    =.  excluded-txs.c  (~(put h-in excluded-txs.c) tx-id)
    [~ c]
  =/  ready-blocks=(list block-id:t)
    %-  ~(rep h-in bnb)
    |=  [=block-id:t ready=(list block-id:t)]
    =/  pending  (~(get h-by pending-blocks.c) block-id)
    ?~  pending  ready
    =/  pag  page.u.pending
    =/  needed
      %-  ~(rep z-in ~(tx-ids get:page:t pag))
      |=  [=tx-id:t needed=(h-set tx-id:t)]
      ^-  (h-set tx-id:t)
      ?.  (~(has h-by raw-txs.c) tx-id)
        (~(put h-in needed) tx-id)
      needed
    ::  if the block is ready, add it to the ready list
    ?:  =(*(h-set tx-id:t) needed)
      [block-id ready]
    ready
  [ready-blocks c]
::
::  replace an already-stored raw-tx with a strictly smaller valid canonical
::  variant carrying the identical tx-id (preserving heard-at and all set invariants)
++  replace-raw-tx
  ~/  %replace-raw-tx
  |=  =raw-tx:t
  ^-  consensus-state:dk
  =/  =tx-id:t  ~(id get:raw-tx:t raw-tx)
  =/  existing=(unit [raw-tx=raw-tx:t heard-at=@])
    (~(get h-by raw-txs.c) tx-id)
  ?~  existing  c
  =.  raw-txs.c  (~(put h-by raw-txs.c) tx-id [raw-tx heard-at.u.existing])
  c
::
::  drop a transaction. This will crash if any block needs the transaction
++  drop-tx
  ~/  %drop-tx
  |=  =tx-id:t
  ^-  consensus-state:dk
  ?<  (~(has h-by blocks-needed-by.c) tx-id)
  ?>  (~(has h-in excluded-txs.c) tx-id)
  =/  raw-tx  raw-tx:(~(got h-by raw-txs.c) tx-id)
  =.  raw-txs.c  (~(del h-by raw-txs.c) tx-id)
  =.  excluded-txs.c  (~(del h-in excluded-txs.c) tx-id)
  =.  spent-by.c
    %-  ~(rep z-in ~(input-names get:raw-tx:t raw-tx))
    |=  [=nname:t sb=_spent-by.c]
    (~(del h-ju sb) nname ~(id get:raw-tx:t raw-tx))
  c
::
::  transactions which may be dropped (excluded and lower than minimum retention height)
++  dropable-txs
  ~/  %dropable-txs
  |=  retain=(unit @)
  ^-  (h-set tx-id:t)
  ?~  heaviest-block.c  *(h-set tx-id:t)
  ?:  =(*(h-set tx-id:t) excluded-txs.c)
    *(h-set tx-id:t)
  =/  height  ~(height get:local-page:t (~(got h-by blocks.c) u.heaviest-block.c))
  ::  Hoist the heaviest balance map out of the per-tx fold: it is
  ::  loop-invariant (depends only on balance.c / heaviest-block.c, neither
  ::  mutated here). Each tx then probes the map directly for its handful of
  ::  inputs, so the spent-fold is O(|excluded-txs| * k * log |balance|) with
  ::  k tiny -- and, crucially, we never materialize the full balance key-set
  ::  (no O(|balance|) per-GC allocation). |excluded-txs| is also typically
  ::  tiny. Same predicate as the per-tx (inputs-in-heaviest-balance raw).
  =/  cur-balance=(h-map nname:t nnote:t)  get-cur-balance
  =/  spent=(h-set tx-id:t)
    %-  ~(rep h-in excluded-txs.c)
    |=  [=tx-id:t spent=(h-set tx-id:t)]
    ^-  (h-set tx-id:t)
    =/  raw-tx  raw-tx:(~(got h-by raw-txs.c) tx-id)
    ?.  (inputs-in-balance raw-tx cur-balance)
      (~(put h-in spent) tx-id)
    spent
  ?~  retain  spent
  ?:  (lth height u.retain)  spent
  =/  min-height  (sub height u.retain)
  %-  ~(rep h-in excluded-txs.c)
  |=  [=tx-id:t dropable=_spent]
  =/  [=raw-tx:t heard-at=@]  (~(got h-by raw-txs.c) tx-id)
  ?:  (lte heard-at min-height)
    (~(put h-in dropable) tx-id)
  dropable
::
::  drop all dropable transactions
++  drop-dropable-txs
  ~/  %drop-dropable-txs
  |=  retain=(unit @)
  ^-  consensus-state:dk
  %-  ~(rep h-in (dropable-txs retain))
  |=  [=tx-id:t con=_c]
  =.  c  con
  (drop-tx tx-id)
::
::
:::  Tx age window used when pending-block retention is unbounded. Excluded txs
:::  have no count, size, or fee eviction, so a finite lease keeps GC, mining,
:::  and re-gossip bounded.
++  unbounded-tx-retain  80
::  garbage-collect state
++  garbage-collect
  ~/  %garbage-collect
  |=  retain=(unit @)
  ^-  consensus-state:dk
  ::  Finite retain is honored for both pending blocks and excluded txs. When
  ::  retain is ~, pending blocks stay unbounded but excluded txs get a finite
  ::  lease because they have no count, size, or fee eviction.
  =/  tx-retain=(unit @)
    ?~  retain  `unbounded-tx-retain
    retain
  ~>  %slog.[0 (cat 3 'garbage-collect: excluded-txs count ' (rsh [3 2] (scot %ui ~(wyt h-in excluded-txs.c))))]
  =.  c  (drop-dropable-blocks retain)
  ::  Txs of a freshly orphaned branch are handed back to the mempool at reorg
  ::  time by +release-orphaned-branch, which runs before this. They land in
  ::  excluded-txs, so the sweep below applies to them like any other mempool
  ::  tx: if the winning chain spent their inputs via some other tx they are
  ::  dropped here rather than parked in the mempool unspendable.
  (drop-dropable-txs tx-retain)
--
