/=  dk  /apps/dumbnet/lib/types
/=  sp  /common/stark/prover
/=  dumb-transact  /common/tx-engine
/=  dumb-consensus  /apps/dumbnet/lib/consensus
/=  asert  /apps/dumbnet/lib/asert
/=  dcon  /apps/dumbnet/lib/consensus
/=  *  /common/h-zoon
::
:: everything to do with mining and mining state
::
~%  %dumb-miner  ..ut  ~
|_  [m=mining-state:dk d=derived-state:dk =blockchain-constants:dumb-transact]
+*  t  ~(. dumb-transact blockchain-constants)
+|  %admin
::  +set-mining: set .mining
++  set-mining
  ~/  %set-mining
  |=  mine=?
  ^-  mining-state:dk
  m(mining mine)
::  +set-v0-shares: validate and set .v0-shares
++  set-v0-shares
  ~/  %set-v0-shares
  |=  shr=(list [sig:v0:t @])
  =/  s=shares:v0:t  (~(gas z-by *(z-map sig:v0:t @)) shr)
  ?.  (validate:shares:v0:t s)
    ~|('invalid shares' !!)
  m(v0-shares s)
:: set-shares: validate and set .shares
++  set-shares
  ~/  %set-shares
  |=  shr=(list [hash:t @])
  =/  s=shares:t  (~(gas z-by *(z-map hash:t @)) shr)
  ?.  (validate:shares:t s)
    ~|('invalid shares' !!)
  m(shares s)
::
::  Mining requires a recipient in either reward era.
++  no-keys-set  ?&(=(*shares:v0:t v0-shares.m) =(*shares:t shares.m))
::
+|  %candidate-block
++  set-pow
  ~/  %set-pow
  |=  prf=pow-artifact:t
  ^-  mining-state:dk
  ?^  -.candidate-block.m
    =/  old-prf=proof:sp  (need ((soft proof:sp) prf))
    m(pow.candidate-block (some old-prf))
  m(pow.candidate-block (some prf))
::
++  set-digest
  ^-  mining-state:dk
  ?^  -.candidate-block.m  m(digest.candidate-block (compute-digest:page:t candidate-block.m))
  m(digest.candidate-block (compute-digest:page:t candidate-block.m))
::
++  candidate-block-below-max-size
  %+  lte
    %+  add  (compute-size-without-txs:page:t candidate-block.m)
    size.candidate-acc.m
  max-block-size:t
::
::  +raw-tx-fees: sum declared spend fees without running full validation
++  raw-tx-fees
  |=  raw=raw-tx:t
  ^-  coins:t
  ?^  -.raw
    %+  roll  ~(val z-by inputs.raw)
    |=  [ip=input:v0:t acc=coins:t]
    (add acc fee.spend.ip)
  (roll-fees:spends:t spends.raw)
::
::  +apply-fee-diff: update candidate block coinbase split for a fee delta
++  apply-fee-diff
  |=  [pag=page:t fee-diff=coins:t new-fees=coins:t]
  ^-  page:t
  ?:  =(0 fee-diff)  pag
  =/  cb=coinbase-split:t  ~(coinbase get:page:t pag)
  =/  old-assets=coins:t
    ?-  -.cb
      %0  %+  roll  ~(val z-by +.cb)
          |=  [c=coins:t sum=coins:t]
          (add c sum)
      %1  %+  roll  ~(val z-by +.cb)
          |=  [c=coins:t sum=coins:t]
          (add c sum)
    ==
  =/  new-assets=coins:t  (add old-assets fee-diff)
  ?^  -.pag
    pag(coinbase (new:v0:coinbase-split:t new-assets v0-shares.m))
  ::  v1 candidate: dispatch on activation height. Post-activation
  ::  uses the fee-aware 80/20 fund-aware builder (014-aletheia) which
  ::  takes emission and fees separately so the fund slot is computed
  ::  from the subsidy alone; pre-activation retains the existing
  ::  proportional-allocation arm.
  ?:  (pre-asert-activation:t height.pag)
    pag(coinbase (new:v1:coinbase-split:t new-assets shares.m))
  =/  emission=coins:t
    (emission-calc:coinbase:t height.pag)
  pag(coinbase (new-with-fund-share:v1:coinbase-split:t emission new-fees shares.m))
::
::  +inputs-in-candidate-balance: cheap membership check against candidate-acc
++  inputs-in-candidate-balance
  |=  raw=raw-tx:t
  ^-  ?
  =/  ins=(z-set nname:t)  ~(input-names get:raw-tx:t raw)
  ?:  =(~ ins)  %.n
  %-  ~(all z-in ins)
  |=  nam=nname:t
  (~(has h-by balance.candidate-acc.m) nam)
::
::  +v0-context-preflight: cheap pre-check of v0 inputs and timelocks against
::  the live candidate balance before running full +process:tx-acc.
++  v0-context-preflight
  |=  [raw=raw-tx:v0:t cand-height=page-number:t]
  ^-  ?
  =/  res=(each timelock-range:t ~)
    %+  roll  ~(val z-by inputs.raw)
    |:  [ip=*input:v0:t acc=`(each timelock-range:t ~)`[%.y *timelock-range:t]]
    ?.  ?=(%.y -.acc)  acc
    ?.  =(`note.ip (~(get h-by balance.candidate-acc.m) name.note.ip))
      [%.n ~]
    :-  %.y
    %+  merge:timelock-range:t  p.acc
    %+  fix-absolute:timelock:t
      timelock.note.ip
    origin-page.note.ip
  ?.  ?=(%.y -.res)  %.n
  (check:timelock-range:t p.res cand-height)
::
::  +check-sc-cheap-fast: O(1) non-hashing spend-condition check (%tim, %brn,
::  and %pkh signature count / key-set membership) before any Tip5 hashing.
++  check-sc-cheap-fast
  |=  [sc=spend-condition:v1:t ctx=check-context:t]
  ^-  ?
  %+  levy  sc
  |=  p=lock-primitive:t
  ^-  ?
  ?-  -.p
    %tim  (check:tim:v1:t +.p ctx)
    %hax  %.y
    %brn  %.n
    %pkh
      ?&  =(m.+.p ~(wyt z-by pkh.witness.ctx))
          =(~ (~(dif z-in ~(key z-by pkh.witness.ctx)) h.+.p))
      ==
  ==
::
::  +check-sc-cheap-hash: non-signature Tip5 hash checks (%hax preimages and
::  %pkh pubkey-to-hash bindings) after the O(1) pass has succeeded.
++  check-sc-cheap-hash
  |=  [sc=spend-condition:v1:t ctx=check-context:t]
  ^-  ?
  %+  levy  sc
  |=  p=lock-primitive:t
  ^-  ?
  ?-  -.p
    %tim  %.y
    %hax  (check:hax:v1:t +.p ctx)
    %brn  %.n
    %pkh
      %-  ~(rep z-by pkh.witness.ctx)
      |=  [[h=hash:t pk=schnorr-pubkey:t sig=schnorr-signature:t] a=?]
      ?&  a
          =(h (hash:schnorr-pubkey:t pk))
      ==
  ==
::
::  +v1-context-preflight: cheap non-signature contextual pre-check against
::  candidate-acc. Runs a zero-hashing pass over all spends first (note
::  presence, versions, gifts+fee, fund maturity, bythos gate, %tim, %brn,
::  %pkh count/key-set) so expired timelocks fail in O(1) before note-data
::  flattening/merging or Tip5 hashing (parent-hash, lock-merkle-proof, %hax,
::  pubkey hashes), and before full +process:tx-acc.
++  v1-context-preflight
  |=  [raw=raw-tx:v1:t cand-height=page-number:t]
  ^-  ?
  =/  fund-min=(unit page-number:t)  (fund-minimum-at:t cand-height)
  =/  sps-list=(list [nname:t spend:v1:t])  ~(tap z-by spends.raw)
  ::  Pass 1: zero Tip5 hashing, zero note-data merging
  =/  fast-ok=?
    %+  levy  sps-list
    |=  [nam=nname:t sp=spend:v1:t]
    ^-  ?
    =/  mnote=(unit nnote:t)  (~(get h-by balance.candidate-acc.m) nam)
    ?~  mnote  %.n
    =/  note=nnote:t  u.mnote
    ?-    -.sp
        %0
      ?:  ?=(@ -.note)  %.n
      (check-gifts-and-fee:spend:v1:t sp note)
        %1
      ?:  ?=(^ -.note)  %.n
      ?.  =(%1 version.note)  %.n
      ?.  (check-gifts-and-fee:spend:v1:t sp note)  %.n
      =/  lock=hash:t  (lock-hash:nnote-1:v1:t note)
      =/  lmp=lock-merkle-proof:v1:t  lmp.witness.+.sp
      =/  ctx=check-context:t
        :*  cand-height
            origin-page.note
            *hash:t
            witness.+.sp
            bythos-phase.blockchain-constants
            fund-min
        ==
      =/  sc=spend-condition:v1:t
        ?:  ?=([%full * * *] lmp)
          =+  [ver msc ax mp]=lmp
          msc
        =+  [msc ax mp]=lmp
        msc
      ?:  =(lock fund-note-firstname:t)
        ?&  ?~(fund-min %.y (gte cand-height (add origin-page.note u.fund-min)))
            ?=(^ sc)
            (check-sc-cheap-fast sc ctx)
        ==
      =/  bythos-ok=?
        ?:  ?=([%full * * *] lmp)
          (gte cand-height bythos-phase.blockchain-constants)
        %.y
      ?&  bythos-ok
          (check-sc-cheap-fast sc ctx)
      ==
    ==
  ?.  fast-ok  %.n
  ::  Pass 2: fee and note-data limits
  ?.  (meets-min-fee:spends:t [spends.raw cand-height])
    %.n
  ?:  (note-data-exceeds-max:spends:v1:t spends.raw max-size.data.blockchain-constants)
    %.n
  ::  Pass 3: Tip5 hash checks (still zero Schnorr verification / build-outputs)
  %+  levy  sps-list
  |=  [nam=nname:t sp=spend:v1:t]
  ^-  ?
  =/  note=nnote:t  (~(got h-by balance.candidate-acc.m) nam)
  ?-    -.sp
      %0
    ?<  ?=(@ -.note)
    (verify-without-signatures:spend-0:v1:t +.sp note)
      %1
    ?<  ?=(^ -.note)
    ?.  ?|  (lth cand-height ai-pow-activation-height.blockchain-constants)
            (verify-parent-hashes:spend-1:v1:t +.sp note)
        ==
      %.n
    =/  lock=hash:t  (lock-hash:nnote-1:v1:t note)
    =/  lmp=lock-merkle-proof:v1:t  lmp.witness.+.sp
    =/  ctx=check-context:t
      :*  cand-height
          origin-page.note
          *hash:t
          witness.+.sp
          bythos-phase.blockchain-constants
          fund-min
      ==
    =/  sc=spend-condition:v1:t
      ?:  ?=([%full * * *] lmp)
        =+  [ver msc ax mp]=lmp
        msc
      =+  [msc ax mp]=lmp
      msc
    ?:  =(lock fund-note-firstname:t)
      ?&  =(protocol-fund-address:t (hash:lock:t sc))
          (check-sc-cheap-hash sc ctx)
      ==
    ?&  (check:lock-merkle-proof:v1:t lmp lock)
        (check-sc-cheap-hash sc ctx)
    ==
  ==
::
::  grab all raw-txs that could possibly be included in block.
::  note that this map could include txs that are not spendable
::  from the current heaviest balance. we rely on the logic inside
::  of process:tx-acc to catch these txs and reject them.
++  candidate-txs
  ~/  %candidate-txs
  |=  c=consensus-state:dk
  ^-  (h-map tx-id:t raw-tx:t)
  |^
    %-  ~(rep h-in candidate-tx-ids)
    |=  [=tx-id:t txs=(h-map tx-id:t raw-tx:t)]
    =/  raw  raw-tx:(~(got h-by raw-txs.c) tx-id)
    ::  Pending forks retain their raw transactions for several blocks.  Once
    ::  one of those transactions has spent an input on the heaviest chain it
    ::  cannot enter our candidate; reject it with the cheap balance-membership
    ::  test instead of repeatedly running the full transaction accumulator.
    ?.  (~(inputs-in-heaviest-balance dumb-consensus c d blockchain-constants) raw)
      txs
    (~(put h-by txs) [tx-id raw])
  ::
  ::  union of excluded tx-ids and pending block tx ids
  ::  excluding tx-ids already included in candidate block
  ++  candidate-tx-ids
    %-  %~  dif  h-in
        (~(uni h-in excluded-txs.c) pending-block-tx-ids)
    (zh-silt ~(tx-ids get:page:t candidate-block.m))
  ::
  ::  set of available raw-txs from pending blocks
  ++  pending-block-tx-ids
    ^-  (h-set tx-id:t)
    %-  ~(rep h-by pending-blocks.c)
    |=  [[block-id:t pag=page:t *] all=(h-set tx-id:t)]
    ^-  (h-set tx-id:t)
    %-  ~(rep h-in (zh-silt ~(tx-ids get:page:t pag)))
    |=  [=tx-id:t all=_all]
    ?:  (~(has h-by raw-txs.c) tx-id)
      (~(put h-in all) tx-id)
    all
  --
::
::  +update-candidate-block: updates candidate block if interval is hit
::
::  updates timestamp and adds txs to candidate block. this should be run
::  every time we get a poke.
::
++  update-candidate-block
  ~/  %update-candidate-block
  |=  [c=consensus-state:dk now=@da]
  ^-  [? mining-state:dk]
  ?:  ?|  =(%.n mining.m)
          =(*page:t candidate-block.m)
          no-keys-set
      ==
    ::  not mining or no candidate block is set so no need to update
    [%.n m]
  ?:  %+  gte  ~(timestamp get:page:t candidate-block.m)
      (time-in-secs:page:t (sub now update-candidate-interval:t))
    ::  has not reached interval (default ~m2), so leave timestamp alone
    [%.n m]
  =/  min-ts=@
    (~(gut h-by min-timestamps.c) ~(parent get:page:t candidate-block.m) 0)
  =/  clamped-ts=@
    (max (time-in-secs:page:t now) min-ts)
  =.  candidate-block.m
    ?^  -.candidate-block.m
      candidate-block.m(timestamp clamped-ts)
    candidate-block.m(timestamp clamped-ts)
  =/  log-message
    %^  cat  3
      'update-candidate-block: Candidate block timestamp updated: '
    (scot %$ ~(timestamp get:page:t candidate-block.m))
  ~>  %slog.[0 log-message]
  :-  %.y
  (add-txs-to-candidate c)
::
++  add-txs-to-candidate
  ~/  %add-txs-to-candidate
  |=  c=consensus-state:dk
  ^-  mining-state:dk
  ::  if the mining pubkey is not set, do nothing
  ?:  ?|(=(%.n mining.m) no-keys-set)  m
  %-  ~(rep h-by (candidate-txs c))
  |=  [[=tx-id:t raw=raw-tx:t] min=_m]
  =.  m  min
  (heard-new-tx raw)
::
::
::  +heard-new-tx: potentially changes candidate block in reaction to a raw-tx
++  heard-new-tx
  ~/  %heard-new-tx
  |=  raw=raw-tx:t
  ^-  mining-state:dk
  =/  =tx-id:t  ~(id get:raw-tx:t raw)
  =/  log-message
    %+  rap  3
    :~  'heard-new-tx: '
        'Miner received new transaction: '
        (to-b58:hash:t tx-id)
    ==
  ~>  %slog.[0 log-message]
  ::  if mining is disabled, no candidate block is set, or no keys are set, do nothing
  ?:  ?|(=(%.n mining.m) =(*page:t candidate-block.m) no-keys-set)  m
  ::
  ::  if the transaction is already in the candidate block, do nothing
  ?:  (~(has z-in ~(tx-ids get:page:t candidate-block.m)) tx-id)
    m
  =/  cand-height=page-number:t  ~(height get:page:t candidate-block.m)
  =/  log-message-cannot-add
    %+  rap  3
    :~  'heard-new-tx: '
        'Transaction '
        (to-b58:hash:t tx-id)
        ' cannot be added to candidate block.'
    ==
  =/  log-message-exceeds-max-size
    %+  rap  3
    :~  'heard-new-tx: '
        'Exceeds max block size, not adding tx: '
        (to-b58:hash:t tx-id)
    ==
  ::  1. Fast version / era gate before any sizing or validation work
  =/  era-ok=?
    ?^  -.raw
      (lth cand-height v1-phase:t)
    (gte cand-height v1-phase:t)
  ?.  era-ok
    ~>  %slog.[3 log-message-cannot-add]
    m
  ::  2. Fast candidate-balance membership check: skips empty-input txs and
  ::     intra-block double-spends before jamming raw-tx or running process:tx-acc
  ?.  (inputs-in-candidate-balance raw)
    ~>  %slog.[3 log-message-cannot-add]
    m
  ::  3. Exact prospective max-block-size gate BEFORE running process:tx-acc.
  ::     Computes the prospective header with tx-id and updated coinbase so
  ::     oversize transactions cannot trigger full output-building or signature
  ::     verification on every update-candidate-block sweep.
  =/  new-tx-ids  (~(put z-in ~(tx-ids get:page:t candidate-block.m)) tx-id)
  =/  prospective-fee-diff=coins:t  (raw-tx-fees raw)
  =/  prospective-new-fees=coins:t  (add fees.candidate-acc.m prospective-fee-diff)
  =/  prospective-block=page:t
    =/  with-id=page:t
      ?^  -.candidate-block.m
        candidate-block.m(tx-ids new-tx-ids)
      candidate-block.m(tx-ids new-tx-ids)
    (apply-fee-diff with-id prospective-fee-diff prospective-new-fees)
  =/  prospective-base-size=@  (compute-size-without-txs:page:t prospective-block)
  ?:  (gte (add prospective-base-size size.candidate-acc.m) max-block-size:t)
    ~>  %slog.[3 log-message-exceeds-max-size]
    m
  =/  tx-size=@  ~(size get:raw-tx:t raw)
  ?:  (gth (add prospective-base-size (add size.candidate-acc.m tx-size)) max-block-size:t)
    ~>  %slog.[3 log-message-exceeds-max-size]
    m
  ::  4. Non-signature contextual preflight: rejects expired/unreached
  ::     timelocks, fee/note-data violations, and lock/parent-hash mismatches
  ::     before running full process:tx-acc.
  =/  preflight-ok=?
    %+  fall
      %-  mole
      |.
      ?^  -.raw
        (v0-context-preflight raw cand-height)
      (v1-context-preflight raw cand-height)
    %.n
  ?.  preflight-ok
    ~>  %slog.[3 log-message-cannot-add]
    m
  ::  5. Full accumulator validation and exact post-commit size guard
  =/  old-mining-state  m
  =.  height.candidate-acc.m  cand-height
  =/  proc-res=(unit (reason:dk tx-acc:t))
    (mole |.((process:tx-acc:t candidate-acc.m raw)))
  ?~  proc-res
    ~>  %slog.[3 log-message-cannot-add]
    old-mining-state
  =/  new-acc=(reason:dk tx-acc:t)  u.proc-res
  ?.  ?=(%.y -.new-acc)
    ~>  %slog.[3 log-message-cannot-add]
    old-mining-state
  ::  we can add tx to candidate-block
  =.  candidate-block.m
    ?^  -.candidate-block.m
      candidate-block.m(tx-ids new-tx-ids)
    candidate-block.m(tx-ids new-tx-ids)
  =/  old-fees=coins:t  fees.candidate-acc.m
  =.  candidate-acc.m  +.new-acc
  =/  new-fees=coins:t  fees.candidate-acc.m
  =/  log-message-added-tx
      %+  rap  3
      :~  'heard-new-tx: '
          'Added transaction '
          (to-b58:hash:t tx-id)
          ' to the candidate block.'
      ==
  ::  check if new-fees != old-fees to determine if split should be recalculated.
  ::  since we don't have replace-by-fee
  ?:  =(new-fees old-fees)
    ::  fees are equal so no need to recalculate split
    ?.  candidate-block-below-max-size
      ~>  %slog.[3 log-message-exceeds-max-size]
      old-mining-state
    ~>  %slog.[3 log-message-added-tx]
    m
  ::  fees are unequal. for this miner, fees are only ever monotonically
  ::  incremented and so this assertion should never fail.
  ?>  (gth new-fees old-fees)
  =/  fee-diff=coins:t  (sub new-fees old-fees)
  =.  candidate-block.m  (apply-fee-diff candidate-block.m fee-diff new-fees)
  ::  check size of candidate block
  ?.  candidate-block-below-max-size
    ~>  %slog.[3 log-message-exceeds-max-size]
    old-mining-state
  ~>  %slog.[3 log-message-added-tx]
  m
::
::  +heard-new-block: refreshes the candidate block to be mined in reaction to a new block
::
::    when we hear a new heaviest block, we need to update the candidate we're attempting
::    to mine. that means we should update the parent and page number of the block, and carry
::    over any transactions we had previously been attempting to include that werent
::    included in the most recent block.
++  heard-new-block
  ~/  %heard-new-block
  |=  [c=consensus-state:dk now=@da]
  ^-  mining-state:dk
  ?.  mining.m  m
  ::
  ::  do a sanity check that we have a heaviest block, and that the heaviest block
  ::  is not the parent of our current candidate block
  ?~  heaviest-block.c
    ::  genesis block has its own codepath, which is why this conditional does not attempt
    ::  to generate the genesis block
    =/  log-message
      %+  rap  3
      :~  'heard-new-block: '
          'Attempted to generate new candidate block when we have no genesis block'
    ==
  ~>  %slog.[0 log-message]
  m
?:  =(u.heaviest-block.c ~(parent get:page:t candidate-block.m))
    =/  log-message
      %+  rap  3
      :~  'heard-new-block: '
          'Heaviest block unchanged, do not generate new candidate block'
      ==
    ~>  %slog.[0 log-message]
    m
  ?:  no-keys-set
    =/  log-message
      %+  rap  3
      :~  'heard-new-block: '
          'No pubkey(s) set so no new candidate block will be generated'
      ==
    ~>  %slog.[0 log-message]
    m
  =/  log-message
    ^-  @t
    %+  rap  3
    :~  'heard-new-block: '
        'Generating new candidate block with parent: '
        (to-b58:hash:t u.heaviest-block.c)
    ==
  ~>  %slog.[0 log-message]
  =/  parent-local=local-page:t  (~(got h-by blocks.c) u.heaviest-block.c)
  =/  parent=page:t  (to-page:local-page:t parent-local)
  ::  determine the target the candidate (child of .parent) must have.
  =/  candidate-height=@  +(~(height get:page:t parent))
  ::  The shared candidate is ZK-targeted. The kernel derives and emits the
  ::  corresponding AI-targeted variant after AI activation. Before ASERT,
  ::  target selection falls through to the epoch-stored target.
  =/  candidate-target=bignum:bignum:t
    ?:  (post-asert-activation:t candidate-height)
      ::  ZK target selection uses the 150s pre-AI regime or the branch-local
      ::  214s post-AI regime according to candidate height.
      ::
      ::  The immediate parent's branch-local state carries the latest ZK head
      ::  and count, so long AI-only gaps remain O(1) and cannot influence ZK.
      (~(compute-target-zk-asert dcon c d blockchain-constants) candidate-height u.heaviest-block.c)
    (~(got h-by targets.c) u.heaviest-block.c)
  =.  candidate-block.m
    =/  base-candidate=page:t
      ?^  -.parent
        ::  v0 parent -
        ::    if candidate height is less than cutoff, use v0 new-candidate with v0 shares
        ::    otherwise use v1 new-candidate with v1 shares
        ?:  (lth +(height.parent) v1-phase.blockchain-constants)
          (new-candidate:v0:page:t parent now candidate-target v0-shares.m)
        (new-candidate:page:t parent now candidate-target shares.m phase.zk-asert.blockchain-constants)
      ::  v1 parent - use v1 new-candidate with v1 shares
      (new-candidate:page:t parent now candidate-target shares.m phase.zk-asert.blockchain-constants)
    =/  min-ts=@  (~(gut h-by min-timestamps.c) u.heaviest-block.c 0)
    =/  clamped-ts=@  (max ~(timestamp get:page:t base-candidate) min-ts)
    ?^  -.base-candidate
      base-candidate(timestamp clamped-ts)
    base-candidate(timestamp clamped-ts)
  =.  candidate-acc.m
    %+  new:tx-acc:t
      (~(get h-by balance.c) u.heaviest-block.c)
    ~(height get:page:t candidate-block.m)
  ::
  ::  roll over the candidate txs and try to include them in the new candidate block
  (add-txs-to-candidate c)
--
