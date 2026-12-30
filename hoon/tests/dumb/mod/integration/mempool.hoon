/=  helpers  /tests/dumb/helpers
/=  txe  /common/tx-engine
/=  zoon  /common/zoon
/=  z  /common/zeke
/=  *  /common/test
|%
++  h  ~(. helpers bc-v1-phase-provable:helpers)
++  t  ~(. txe bc-v1-phase-provable:helpers)
++  bc-v1-timelock
  %*  .  bc-v1-phase-provable:helpers
    coinbase-timelock-min  2
  ==
::  v1 mempool context validation tests
++  test-v1-mempool-accept-valid
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  =/  =cause:h  [%fact %0 %heard-tx raw]
  =^  effs=(list effect:h)  nockchain
    (pok:h cause nockchain)
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  %+  expect-eq
    !>([%.y %.n %.y])
  !>  :*  (~(has-excluded k-by:h nockchain) tx-id)
          (~(has-bnb-raw-tx k-by:h nockchain) tx-id)
          (~(has-raw-tx k-by:h nockchain) tx-id)
      ==
:::
++  test-v1-mempool-reject-under-minimum-fee
  =+  [nockchain raw]=(setup-v1-spendable-tx 0)
  =/  =cause:h  [%fact %0 %heard-tx raw]
  =^  effs=(list effect:h)  nockchain
    (pok:h cause nockchain)
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  %+  expect-eq
    !>([%.y %.y %.y])
  !>  :*  !(~(has-excluded k-by:h nockchain) tx-id)
          !(~(has-raw-tx k-by:h nockchain) tx-id)
          !(~(has z-in:zoon (filter-heard-tx-effects:h effs)) raw)
      ==
::  An underpriced body must leave no reservation or seen effect. A later
::  correctly priced spend of the same coin remains admissible.
++  test-v1-mempool-reprice-after-peer-rejection
  =+  [nockchain cheap]=(setup-v1-spendable-tx 0)
  =+  [other priced]=(setup-v1-spendable-tx 256)
  ?>  =(~(input-names get:raw-tx:t cheap) ~(input-names get:raw-tx:t priced))
  =/  before  internal.outer.nockchain
  =^  first  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx cheap] nockchain)
  =^  again  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx cheap] nockchain)
  ?>  ?&(=(~ first) =(~ again) =(before internal.outer.nockchain))
  =^  accepted  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx priced] nockchain)
  %+  expect-eq
    !>([%.y %.y])
  !>  :*  (~(has-raw-tx k-by:h nockchain) ~(id get:raw-tx:t priced))
          (~(has z-in:zoon (filter-heard-tx-effects:h accepted)) priced)
      ==

:::
:::  +test-v0-mempool-reject-tx-at-cutoff: when the next candidate is at the
:::  v1 cutover, v0 txs can no longer be mined, so admission must discard them
:::  instead of retaining and re-gossiping permanently unmineable transactions.
++  test-v0-mempool-reject-tx-at-cutoff
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain
    (add-n-pages-integration:h genesis 1 nockchain)
  =/  page-v0=page:t  (snag 0 pages)
  =/  coin=coinbase:t  (new:v0:coinbase:t page-v0 p:default-keys-1:h)
  ?>  ?=(^ -.coin)
  =/  raw=raw-tx:t
    %-  from-inputs:v0:raw-tx:t
    %-  new:v0:inputs:t
    %:  simple-from-note:new:v0:input:t
        p:default-keys-2:h
        coin
        s:default-keys-1:h
    ==
  ::  sanity: the raw-tx is v0-shaped. The current tip is v1-phase - 1, so
  ::  its only candidate height is exactly v1-phase and rejects v0 txs.
  ?>  ?=(^ -.raw)
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  =^  effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  %+  expect-eq
    !>([%.y %.y %.y])
  !>  :*  !(~(has-excluded k-by:h nockchain) tx-id)
          !(~(has-raw-tx k-by:h nockchain) tx-id)
          !(~(has z-in:zoon (filter-heard-tx-effects:h effs)) raw)
      ==
:::
:::  +test-v0-mempool-accepts-pre-cutoff: before the v1 cutover, v0 txs are
:::  minable and admission must still accept them.
++  test-v0-mempool-accepts-pre-cutoff
  =+  h-v0=~(. helpers bc-max-block-size-medium-v0-provable:helpers)
  =+  t-v0=~(. txe bc-max-block-size-medium-v0-provable:helpers)
  =+  [nockchain genesis]=init-nockchain:h-v0
  =^  pages  nockchain
    (add-n-pages-integration:h-v0 genesis 2 nockchain)
  =/  page-v0=page:t-v0  (snag 0 pages)
  =/  coin=coinbase:t-v0  (new:v0:coinbase:t-v0 page-v0 p:default-keys-1:h-v0)
  ?>  ?=(^ -.coin)
  =/  raw=raw-tx:t-v0
    %-  from-inputs:v0:raw-tx:t-v0
    %-  new:v0:inputs:t-v0
    %:  simple-from-note:new:v0:input:t-v0
        p:default-keys-2:h-v0
        coin
        s:default-keys-1:h-v0
    ==
  ::  sanity: the raw-tx is v0-shaped; v1 never activates in this config,
  ::  so the chain is before the cutover and v0 txs are minable
  ?>  ?=(^ -.raw)
  =/  tx-id=tx-id:t-v0  ~(id get:raw-tx:t-v0 raw)
  =^  effs=(list effect:h-v0)  nockchain
    (pok:h-v0 [%fact %0 %heard-tx raw] nockchain)
  %+  expect-eq
    !>([%.y %.y])
  !>  :*  (~(has-excluded k-by:h-v0 nockchain) tx-id)
          (~(has-raw-tx k-by:h-v0 nockchain) tx-id)
      ==
::
++  test-v1-mempool-reject-gifts-fee-mismatch
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain
    (add-n-pages-integration:h genesis 2 nockchain)
  =/  page-v0=page:t  (snag 0 pages)
  =/  coin=coinbase:t
    (new:v0:coinbase:t page-v0 p:default-keys-1:h)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  pk=schnorr-pubkey:t  (snag 0 pks)
  =/  [root=hash:t * *]
    (make-pkh-lock:v1:h 1 ~[pk])
  ::  fee must clear the admission fee floor so this test exercises the
  ::  gifts/fee conservation check, not the fee floor itself
  =/  fee=coins:t  256
  =/  bad-gift=coins:t  (sub (sub assets.coin fee) 1)
  =/  sed=seed:v1:t
    (make-seed:v1:h root bad-gift (hash:nnote:t coin))
  =/  seds=seeds:v1:t  (~(put z-in:zoon *seeds:v1:t) sed)
  =/  sp0=spend-0:v1:t  (new:spend-0:v1:t seds fee)
  =/  sp0=spend-0:v1:t
    (sign:spend-0:v1:t sp0 s:default-keys-1:h)
  =/  nam=nname:t  ~(name get:nnote:t coin)
  =/  sps=spends:v1:t  (~(put z-by:zoon *spends:v1:t) nam [%0 sp0])
  =/  raw=raw-tx:v1:t  (new:raw-tx:v1:t sps)
  ~&  [%v1-mempool-reject-gifts-fee-mismatch raw]
  =^  effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  ?&  !(~(has-raw-tx k-by:h nockchain) id.raw)
          !(~(has-excluded k-by:h nockchain) id.raw)
      ==
  ~
::
++  test-v1-mempool-reject-pkh-missing-sigs
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain
    (add-n-pages-integration:h genesis 2 nockchain)
  =/  page-v1=page:t  (snag 1 pages)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t
    (get-coinbase-from-balance:v1:h page-v1 bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  m=@  (lent pks)
  =/  [root=hash:t sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h m pks)
  ::  fee clears the admission fee floor so this test exercises the
  ::  missing-signature rejection, not the fee floor itself
  =/  fee=coins:t  256
  =/  sed=seed:v1:t
    (make-seed:v1:h root (sub assets.coin fee) (hash:nnote:t coin))
  =/  seds=seeds:v1:t  (~(put z-in:zoon *seeds:v1:t) sed)
  =/  sp1=spend-1:v1:t
    %*  .  *spend-1:v1:t
      witness  *witness:v1:t
      seeds    seds
      fee  fee
    ==
  =/  wit=witness:t
    %*  .  *witness:t
      lmp  (build-lock-merkle-proof:lock:t sc 1)
      pkh  *(z-map:zoon hash:t [pk=schnorr-pubkey:t sig=schnorr-signature:t])
      hax  *(z-map:zoon hash:t *)
      tim  ~
    ==
  =/  sp1=spend-1:v1:t  sp1(witness wit)
  =/  nam=nname:t  ~(name get:nnote:t coin)
  =/  sps=spends:v1:t  (~(put z-by:zoon *spends:v1:t) nam [%1 sp1])
  =/  raw=raw-tx:v1:t  (new:raw-tx:v1:t sps)
  ~&  [%v1-mempool-reject-pkh-missing-sigs raw]
  =^  effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  ?&  !(~(has-raw-tx k-by:h nockchain) id.raw)
          !(~(has-excluded k-by:h nockchain) id.raw)
      ==
  ~
::
++  test-v1-mempool-reject-pkh-wrong-key
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain
    (add-n-pages-integration:h genesis 2 nockchain)
  =/  page-v1=page:t  (snag 1 pages)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t
    (get-coinbase-from-balance:v1:h page-v1 bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  m=@  (lent pks)
  =/  [root=hash:t sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h m pks)
  ::  fee clears the admission fee floor so this test exercises the
  ::  wrong-key rejection, not the fee floor itself
  =/  fee=coins:t  256
  =/  sed=seed:v1:t
    (make-seed:v1:h root (sub assets.coin fee) (hash:nnote:t coin))
  =/  seds=seeds:v1:t  (~(put z-in:zoon *seeds:v1:t) sed)
  =/  sp1=spend-1:v1:t
    %*  .  *spend-1:v1:t
      witness  *witness:v1:t
      seeds    seds
      fee  fee
    ==
  =/  sig-h=hash:t  (sig-hash:spend-1:v1:t sp1)
  =/  pk-wrong=schnorr-pubkey:t
    (snag 0 ~(tap z-in:zoon pubkeys.p:default-keys-2:h))
  =/  wit=witness:t
    (make-pkh-witness:v1:h root sc sig-h ~[[s:default-keys-2:h pk-wrong]])
  =/  sp1=spend-1:v1:t  sp1(witness wit)
  =/  nam=nname:t  ~(name get:nnote:t coin)
  =/  sps=spends:v1:t  (~(put z-by:zoon *spends:v1:t) nam [%1 sp1])
  =/  raw=raw-tx:v1:t  (new:raw-tx:v1:t sps)
  ~&  [%v1-mempool-reject-pkh-wrong-key raw]
  =^  effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  ?&  !(~(has-raw-tx k-by:h nockchain) id.raw)
          !(~(has-excluded k-by:h nockchain) id.raw)
      ==
  ~
::
++  test-v1-mempool-reject-timelock
  =+  h-tim=~(. helpers bc-v1-timelock)
  =+  t-tim=~(. txe bc-v1-timelock)
  =+  [nockchain genesis]=init-nockchain:h-tim
  =^  pages  nockchain
    (add-n-pages-integration:h-tim genesis 2 nockchain)
  =/  page-v1=page:t-tim  (snag 1 pages)
  =/  bal  ~(get-cur-balance k-by:h-tim nockchain)
  =/  coin=nnote:t-tim
    (get-coinbase-from-balance:v1:h-tim page-v1 bal)
  =/  pks=(list schnorr-pubkey:t-tim)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h-tim)
  =/  m=@  (lent pks)
  =/  [root=hash:t-tim sc=spend-condition:v1:t-tim *]
    (make-coinbase-lock:v1:h-tim m pks)
  ::  fee clears the admission fee floor so this test exercises the
  ::  timelock rejection, not the fee floor itself
  =/  fee=coins:t-tim  256
  =/  sed=seed:v1:t-tim
    (make-seed:v1:h-tim root (sub assets.coin fee) (hash:nnote:t-tim coin))
  =/  seds=seeds:v1:t-tim  (~(put z-in:zoon *seeds:v1:t-tim) sed)
  =/  sp1=spend-1:v1:t-tim
    %*  .  *spend-1:v1:t-tim
      witness  *witness:v1:t-tim
      seeds    seds
      fee  fee
    ==
  =/  sig-h=hash:t-tim  (sig-hash:spend-1:v1:t-tim sp1)
  =/  pk=schnorr-pubkey:t-tim  (snag 0 pks)
  =/  wit=witness:t-tim
    (make-pkh-witness:v1:h-tim root sc sig-h ~[[s:default-keys-1:h-tim pk]])
  =/  sp1=spend-1:v1:t-tim  sp1(witness wit)
  =/  nam=nname:t-tim  ~(name get:nnote:t-tim coin)
  =/  sps=spends:v1:t-tim  (~(put z-by:zoon *spends:v1:t-tim) nam [%1 sp1])
  =/  raw=raw-tx:v1:t-tim  (new:raw-tx:v1:t-tim sps)
  ~&  [%v1-mempool-reject-timelock raw]
  =^  effs=(list effect:h-tim)  nockchain
    (pok:h-tim [%fact %0 %heard-tx raw] nockchain)
  ?>  ?&  !(~(has-raw-tx k-by:h-tim nockchain) id.raw)
          !(~(has-excluded k-by:h-tim nockchain) id.raw)
      ==
  ::  One more parent makes the next candidate exactly mature. Admission
  ::  must not lag the miner by validating against the parent height.
  =^  more  nockchain
    (add-n-pages-integration:h-tim page-v1 1 nockchain)
  =^  accepted=(list effect:h-tim)  nockchain
    (pok:h-tim [%fact %0 %heard-tx raw] nockchain)
  %+  expect-eq  !>(%.y)
  !>  (~(has-raw-tx k-by:h-tim nockchain) id.raw)
::
::  +test-v1-mempool-reject-oversize-tx: a transaction too large to ever fit
::  in a block must be discarded on receipt (not stored, not relayed). This
::  closes the pre-packing / block-creation asymmetry that let an oversize tx
::  reach candidate blocks that were then self-rejected as %block-too-large,
::  wedging the chain. Uses a ~10 KB block-size limit and a 25-input coinbase
::  fan-in transaction, which is comfortably over the limit.
++  test-v1-mempool-reject-oversize-tx
  =+  h-med=~(. helpers bc-max-block-size-medium-v0-provable:helpers)
  =+  t-med=~(. txe bc-max-block-size-medium-v0-provable:helpers)
  =+  [nockchain genesis]=init-nockchain:h-med
  =^  pages  nockchain
    (add-n-pages-integration:h-med genesis 85 nockchain)
  =/  raw=raw-tx:t
    %-  from-inputs:v0:raw-tx:t
    %-  multi:new:v0:inputs:t
    %+  turn  (scag 80 pages)
    |=  =page:t
    =/  coin=coinbase:t  (new:v0:coinbase:t page p:default-keys-1:h-med)
    ?>  ?=(^ -.coin)
    %:  simple-from-note:new:v0:input:t
        p:default-keys-2:h-med
        coin
        s:default-keys-1:h-med
    ==
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  ::  sanity: this fan-in tx genuinely cannot fit in a block under the small
  ::  size limit, so a rejection is really the size guard firing (not some
  ::  other check). +compute-size-without-txs is the per-block overhead floor.
  =/  overhead=@  (compute-size-without-txs:page:t *page:t)
  ?>  (gth (add ~(size get:raw-tx:t raw) overhead) max-block-size:t-med)
  =^  effs  nockchain
    (pok:h-med [%fact %0 %heard-tx raw] nockchain)
  %+  expect-eq
    !>(%.n)
  !>((~(has-raw-tx k-by:h-med nockchain) tx-id))
::
:::  Re-broadcast gating for duplicate txs. +heard-tx never re-adds a tx that
:::  is already in raw-txs. Local grpc duplicates are gossiped; peer-origin
:::  duplicates stay silent after %seen.
:::
:::  +setup-v1-spendable-tx: a valid v1 tx spending the coinbase of a 2-block
:::  chain, plus the kernel that chain lives in.
++  setup-v1-spendable-tx
  |=  fee=coins:t
  ^-  [_nockchain:h raw-tx:t]
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain
    (add-n-pages-integration:h genesis 2 nockchain)
  =/  page-v1=page:t  (snag 1 pages)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t
    (get-coinbase-from-balance:v1:h page-v1 bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  m=@  (lent pks)
  =/  [root=hash:t sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h m pks)
  =/  sed=seed:v1:t
    (make-seed:v1:h root (sub assets.coin fee) (hash:nnote:t coin))
  =/  seds=seeds:v1:t  (~(put z-in:zoon *seeds:v1:t) sed)
  =/  sp1=spend-1:v1:t
    %*  .  *spend-1:v1:t
      witness  *witness:v1:t
      seeds    seds
      fee  fee
    ==
  =/  sig-h=hash:t  (sig-hash:spend-1:v1:t sp1)
  =/  pk=schnorr-pubkey:t  (snag 0 pks)
  =/  wit=witness:t
    (make-pkh-witness:v1:h root sc sig-h ~[[s:default-keys-1:h pk]])
  =/  sp1=spend-1:v1:t  sp1(witness wit)
  =/  nam=nname:t  ~(name get:nnote:t coin)
  =/  sps=spends:v1:t  (~(put z-by:zoon *spends:v1:t) nam [%1 sp1])
  [nockchain (new:raw-tx:v1:t sps)]
:::
::  The coinbase lock is one combined condition. Rebuild its honest STUB,
::  retaining the real keys, signatures, seeds and fee from the FULL fixture.
++  setup-v1-stub-axis-pair
  ^-  [_nockchain:h raw-tx:t raw-tx:t]
  =+  [nockchain full]=(setup-v1-spendable-tx 256)
  ?>  ?=(@ -.full)
  =/  [nam=nname:t sp=spend:v1:t]  (snag 0 ~(tap z-by:zoon spends.full))
  ?>  ?=(%1 -.sp)
  =/  proof=lock-merkle-proof:t  lmp.witness.+.sp
  ?>  ?=([%full * * *] proof)
  =/  stub=lock-merkle-proof-stub:v1:t
    (build-lock-merkle-proof-stub:lock:t spend-condition.proof 1)
  ?>  ?=(^ spend-condition.stub)
  =/  wit=witness:t  witness.+.sp
  =/  honest-wit=witness:t  wit(lmp stub)
  =/  bad-wit=witness:t  wit(lmp stub(axis 7))
  =/  honest-sp=spend-1:v1:t  +.sp
  =/  honest-sp=spend-1:v1:t  honest-sp(witness honest-wit)
  =/  bad-sp=spend-1:v1:t  honest-sp(witness bad-wit)
  =/  honest=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 honest-sp]))
  =/  bad=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 bad-sp]))
  ?>  !=(-.nam fund-note-firstname:t)
  ?>  !=(honest bad)
  ?>  =(id.honest id.bad)
  ?>  =(id.honest (compute-id:raw-tx:t honest))
  ?>  =(id.bad (compute-id:raw-tx:t bad))
  ?>  (based:raw-tx:t honest)
  ?>  (based:raw-tx:t bad)
  ?>  (validate:raw-tx:t honest)
  ?>  (validate:raw-tx:t bad)
  ?>  =(seeds.honest-sp seeds.bad-sp)
  ?>  =(fee.honest-sp fee.bad-sp)
  ?>  =(pkh.witness.honest-sp pkh.witness.bad-sp)
  ?>  !=(pkh.witness.honest-sp *(z-map:zoon hash:t [pk=schnorr-pubkey:t sig=schnorr-signature:t]))
  ?>  (verify-signatures:spend-1:v1:t honest-sp)
  ?>  (verify-signatures:spend-1:v1:t bad-sp)
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  tac=tx-acc:t  (new:tx-acc:t `bal +(~(height get:page:t tip)))
  =/  valid  (dispatch:tx-acc:t tac honest)
  =/  invalid  (dispatch:tx-acc:t tac bad)
  ?>  ?=(%.y -.valid)
  ?>  ?=(%.n -.invalid)
  ?>  (valid-stub-axes:raw-tx:t honest)
  ?>  !(valid-stub-axes:raw-tx:t bad)
  [nockchain honest bad]
::::
::  The header must pay the fixture's fee, not the empty-page subsidy alone.
++  stub-axis-child
  |=  [tip=page:t id=tx-id:t]
  ^-  page:t
  =/  candidate=page:t  (make-page-with-txs:v0:h tip ~[id])
  ?>  ?=(@ -.candidate)
  =.  candidate
    candidate(coinbase (new:v1:coinbase-split:t (add 256 (emission-calc:coinbase:t ~(height get:page:t candidate))) default-keys-1-share-v1:h))
  (prove-page:h `page:t`candidate)
::::
++  test-v1-pending-stub-axis-same-id-recovery
  =+  [nockchain honest bad]=setup-v1-stub-axis-pair
  =/  id=tx-id:t  ~(id get:raw-tx:t honest)
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  proven=page:t  (stub-axis-child tip id)
  =/  bid=block-id:t  ~(digest get:page:t proven)
  =^  requested=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block proven] nockchain)
  ?>  (~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(has-bnb-block-id k-by:h nockchain) id bid)
  ?>  !(~(has-raw-tx k-by:h nockchain) id)
  ?>  (~(has z-in:zoon (filter-request-tx-effects:h requested)) id)
  =/  before  ~(con k-by:h nockchain)
  =^  rejected=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/bad [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  ?>  =(~(digest get:page:t tip) ~(heaviest-block k-by:h nockchain))
  ?>  (~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(check-bnb k-by:h nockchain) id bid)
  ?>  !(~(has-raw-tx k-by:h nockchain) id)
  ?>  !(~(has-excluded k-by:h nockchain) id)
  ?>  !(~(has-spent-by-set k-by:h nockchain) ~(input-names get:raw-tx:t bad) id)
  ?>  =(~ (skim rejected |=(e=effect:h ?=([%seen %tx *] e))))
  ?>  =(~ (filter-heard-tx-effects:h rejected))
  =^  accepted=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/honest [%fact %0 %heard-tx honest] nockchain)
  ?>  =(bid ~(heaviest-block k-by:h nockchain))
  ?>  !(~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(check-bnb k-by:h nockchain) id bid)
  ?>  =(`honest (~(get-bnb-raw-tx k-by:h nockchain) id))
  ?>  (~(has-spent-by-set k-by:h nockchain) ~(input-names get:raw-tx:t honest) id)
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
++  test-v1-mempool-stub-axis-bad-then-honest
  =+  [nockchain honest bad]=setup-v1-stub-axis-pair
  =/  id=tx-id:t  ~(id get:raw-tx:t honest)
  =/  before  ~(con k-by:h nockchain)
  =^  rejected=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/bad [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  ?>  !(~(has-raw-tx k-by:h nockchain) id)
  ?>  !(~(has-excluded k-by:h nockchain) id)
  ?>  !(~(has-spent-by-set k-by:h nockchain) ~(input-names get:raw-tx:t bad) id)
  ?>  =(~ (skim rejected |=(e=effect:h ?=([%seen %tx *] e))))
  ?>  =(~ (filter-heard-tx-effects:h rejected))
  =^  accepted=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/honest [%fact %0 %heard-tx honest] nockchain)
  ?>  (~(check-excluded k-by:h nockchain) id)
  ?>  =(`honest (~(get-excluded k-by:h nockchain) id))
  ?>  (~(has z-in:zoon (filter-heard-tx-effects:h accepted)) honest)
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
++  test-v1-mempool-stub-axis-honest-then-bad-resends
  =+  [nockchain honest bad]=setup-v1-stub-axis-pair
  =/  id=tx-id:t  ~(id get:raw-tx:t honest)
  =/  proven=page:t  (stub-axis-child ~(tip-page k-by:h nockchain) id)
  =/  bid=block-id:t  ~(digest get:page:t proven)
  =^  accepted=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx honest] nockchain)
  ?>  (~(check-excluded k-by:h nockchain) id)
  =/  before  ~(con k-by:h nockchain)
  =^  peer=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/bad [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  =^  local=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  ?>  =(`honest (~(get-excluded k-by:h nockchain) id))
  ?>  =(~ (skim (weld peer local) |=(e=effect:h ?=([%seen %tx *] e))))
  ?>  =(~ (filter-heard-tx-effects:h (weld peer local)))
  =^  promoted=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block proven] nockchain)
  ?>  =(bid ~(heaviest-block k-by:h nockchain))
  ?>  =(`honest (~(get-bnb-raw-tx k-by:h nockchain) id))
  ?>  (~(check-bnb k-by:h nockchain) id bid)
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
++  setup-v1-output-source-pair
  |=  [pinned=? valid-source=?]
  ^-  [_nockchain:h raw-tx:t raw-tx:t]
  =+  [nockchain original]=(setup-v1-spendable-tx 256)
  ?>  ?=(@ -.original)
  =/  [nam=nname:t sp=spend:v1:t]
    (snag 0 ~(tap z-by:zoon spends.original))
  ?>  ?=(%1 -.sp)
  =/  honest-sp=spend-1:v1:t  +.sp
  =/  sed=seed:v1:t  (snag 0 ~(tap z-in:zoon seeds.honest-sp))
  ?>  =(~ output-source.sed)
  =/  source=source:t  [(hash:seeds:v1:t seeds.honest-sp) %.n]
  =.  honest-sp
    ?.  pinned  honest-sp
    =/  pinned-seed=seed:v1:t  sed(output-source `source)
    =/  pinned-sp=spend-1:v1:t
      honest-sp(seeds (~(put z-in:zoon *seeds:v1:t) pinned-seed))
    (sign:spend-1:v1:t pinned-sp s:default-keys-1:h)
  =/  honest=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 honest-sp]))
  =/  bad-source=source:t  ?:(valid-source source [p.source %.y])
  =/  bad-seed=seed:v1:t  sed(output-source `bad-source)
  =/  bad-sp=spend-1:v1:t
    honest-sp(seeds (~(put z-in:zoon *seeds:v1:t) bad-seed))
  =/  bad=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 bad-sp]))
  ?>  !=(honest bad)
  ?>  =(id.honest id.bad)
  ?>  =(id.honest (compute-id:raw-tx:t honest))
  ?>  =(id.bad (compute-id:raw-tx:t bad))
  ?>  (based:raw-tx:t honest)
  ?>  (based:raw-tx:t bad)
  ?>  =(witness.honest-sp witness.bad-sp)
  ?>  !=(pkh.witness.honest-sp *(z-map:zoon hash:t [pk=schnorr-pubkey:t sig=schnorr-signature:t]))
  ?>  !=((sig-hash:spend-1:v1:t honest-sp) (sig-hash:spend-1:v1:t bad-sp))
  ?>  (verify-signatures:spend-1:v1:t honest-sp)
  ?>  !(verify-signatures:spend-1:v1:t bad-sp)
  ?>  (validate:raw-tx:t honest)
  ?>  !(validate:raw-tx:t bad)
  ?>  (valid-stub-axes:raw-tx:t bad)
  =/  height=page-number:t  +(~(heaviest-chain-height k-by:h nockchain))
  =/  honest-tx=tx:t  (new:tx:t honest height)
  =/  bad-tx=tx:t  (new:tx:t bad height)
  ?>  (validate:outputs:t ~(outputs get:tx:t honest-tx))
  ?>  =(valid-source (validate:outputs:t ~(outputs get:tx:t bad-tx)))
  [nockchain honest bad]
::::
++  check-v1-pending-output-source-recovery
  |=  valid-source=?
  =+  [nockchain honest bad]=(setup-v1-output-source-pair %.n valid-source)
  =/  id=tx-id:t  ~(id get:raw-tx:t honest)
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  proven=page:t  (stub-axis-child tip id)
  =/  bid=block-id:t  ~(digest get:page:t proven)
  =^  requested=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block proven] nockchain)
  ?>  (~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(has-bnb-block-id k-by:h nockchain) id bid)
  ?>  !(~(has-raw-tx k-by:h nockchain) id)
  ?>  (~(has z-in:zoon (filter-request-tx-effects:h requested)) id)
  =/  before  ~(con k-by:h nockchain)
  =^  rejected=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/bad [%fact %0 %heard-tx bad] nockchain)
  ::  Equality covers every pending dependency and all accepted chain state.
  ?>  =(before ~(con k-by:h nockchain))
  ?>  =(~(digest get:page:t tip) ~(heaviest-block k-by:h nockchain))
  ?>  (~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(check-bnb k-by:h nockchain) id bid)
  ?>  !(~(has-raw-tx k-by:h nockchain) id)
  ?>  !(~(has-excluded k-by:h nockchain) id)
  ?>  !(~(has-spent-by-set k-by:h nockchain) ~(input-names get:raw-tx:t bad) id)
  ?>  =(~ (skim rejected |=(e=effect:h ?=([%seen %tx *] e))))
  ?>  =(~ (filter-heard-tx-effects:h rejected))
  =^  accepted=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/honest [%fact %0 %heard-tx honest] nockchain)
  ?>  =(bid ~(heaviest-block k-by:h nockchain))
  ?>  !(~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(check-bnb k-by:h nockchain) id bid)
  ?>  =(`honest (~(get-bnb-raw-tx k-by:h nockchain) id))
  ?>  (~(has-spent-by-set k-by:h nockchain) ~(input-names get:raw-tx:t honest) id)
  =^  pages  nockchain
    (add-n-pages-integration:h proven 1 nockchain)
  ?>  =(+(~(height get:page:t proven)) ~(heaviest-chain-height k-by:h nockchain))
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
++  test-v1-pending-output-source-same-id-recovery
  (check-v1-pending-output-source-recovery %.n)
::::
++  test-v1-pending-valid-source-same-id-recovery
  (check-v1-pending-output-source-recovery %.y)
::::
++  test-v1-mempool-output-source-local-bad-then-peer-honest
  =+  [nockchain honest bad]=(setup-v1-output-source-pair %.n %.y)
  =/  id=tx-id:t  ~(id get:raw-tx:t honest)
  =/  before  ~(con k-by:h nockchain)
  =^  rejected=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  ?>  =(~ (skim rejected |=(e=effect:h ?=([%seen %tx *] e))))
  ?>  =(~ (filter-heard-tx-effects:h rejected))
  =^  accepted=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx honest] nockchain)
  ?>  (~(check-excluded k-by:h nockchain) id)
  ?>  =(`honest (~(get-excluded k-by:h nockchain) id))
  ?>  (~(has z-in:zoon (filter-heard-tx-effects:h accepted)) honest)
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
:::  Non-null honest source pins remain admissible and locally resendable.
++  test-v1-mempool-pinned-source-honest-then-bad-resends
  =+  [nockchain honest bad]=(setup-v1-output-source-pair %.y %.n)
  =/  id=tx-id:t  ~(id get:raw-tx:t honest)
  =/  proven=page:t  (stub-axis-child ~(tip-page k-by:h nockchain) id)
  =/  bid=block-id:t  ~(digest get:page:t proven)
  =^  accepted=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx honest] nockchain)
  ?>  (~(check-excluded k-by:h nockchain) id)
  =/  before  ~(con k-by:h nockchain)
  =^  peer=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/bad [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  =^  local=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h [%fact %0 %heard-tx bad] nockchain)
  ?>  =(before ~(con k-by:h nockchain))
  ?>  =(`honest (~(get-excluded k-by:h nockchain) id))
  ?>  =(~ (skim (weld peer local) |=(e=effect:h ?=([%seen %tx *] e))))
  ?>  =(~ (filter-heard-tx-effects:h (weld peer local)))
  =^  resend=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h [%fact %0 %heard-tx honest] nockchain)
  ?>  (~(has z-in:zoon (filter-heard-tx-effects:h resend)) honest)
  =^  promoted=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block proven] nockchain)
  ?>  =(bid ~(heaviest-block k-by:h nockchain))
  ?>  =(`honest (~(get-bnb-raw-tx k-by:h nockchain) id))
  ?>  (~(check-bnb k-by:h nockchain) id bid)
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
::  After the first spend is mined its input is gone from the tip. A second
::  spend is not a mempool candidate, but can still complete a sibling page.
++  test-v1-mempool-missing-input-pending-fork
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  ?>  ?=(@ -.raw)
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  [nam=nname:t sp=spend:v1:t]  (snag 0 ~(tap z-by:zoon spends.raw))
  ?>  ?=(%1 -.sp)
  =/  alt=spend-1:v1:t  +.sp
  =/  sed=seed:v1:t  (snag 0 ~(tap z-in:zoon seeds.alt))
  =/  pin=source:t  [(hash:seeds:v1:t seeds.alt) %.n]
  =.  seeds.alt  (~(put z-in:zoon *seeds:v1:t) sed(output-source `pin))
  =.  alt  (sign:spend-1:v1:t alt s:default-keys-1:h)
  =/  fork=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 alt]))
  ?>  !=(id.raw id.fork)
  =^  received  nockchain  (pok:h [%fact %0 %heard-tx raw] nockchain)
  =/  main=page:t  (stub-axis-child tip id.raw)
  =^  mined  nockchain  (pok:h [%fact %0 %heard-block main] nockchain)
  ?>  =(~(digest get:page:t main) ~(heaviest-block k-by:h nockchain))
  ?>  !(~(inputs-in-heaviest-balance k-by:h nockchain) fork)
  =/  before  ~(con k-by:h nockchain)
  =^  seen  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] nockchain)
  ?>  =(~[[%seen %tx id.raw]] seen)
  =^  lied  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx fork(id id.raw)] nockchain)
  ?>  =(~[[%liar-peer 'peer' %tx-id-invalid]] lied)
  =^  discarded  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx fork] nockchain)
  ?>  ?&(=(~ discarded) =(before ~(con k-by:h nockchain)))
  =/  sibling=page:t  (stub-axis-child tip id.fork)
  =/  bid=block-id:t  ~(digest get:page:t sibling)
  =^  requested  nockchain  (pok:h [%fact %0 %heard-block sibling] nockchain)
  ?>  (~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(has z-in:zoon (filter-request-tx-effects:h requested)) id.fork)
  =^  accepted  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx fork] nockchain)
  =/  con  ~(con k-by:h nockchain)
  ?>  (~(has h-by:h blocks.con) bid)
  ?>  !(~(has-pending-block k-by:h nockchain) bid)
  ?>  =(`fork (~(get-bnb-raw-tx k-by:h nockchain) id.fork))
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
::  Both bodies have valid signatures. The first repeats a positive gift
::  across spends; the second signs an incorrect pin. Neither may satisfy
::  even one dependency of a page waiting for both bodies.
++  test-v1-pending-reject-invalid-merged-outputs
  =+  [nockchain raw bad]=(setup-v1-output-source-pair %.n %.n)
  ?>  ?=(@ -.raw)
  ?>  ?=(@ -.bad)
  =/  [nam=nname:t sp=spend:v1:t]  (snag 0 ~(tap z-by:zoon spends.raw))
  =/  duplicate=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon spends.raw) *nname:t sp))
  =/  invalid=spend:v1:t  (~(got z-by:zoon spends.bad) nam)
  ?>  ?=(%1 -.invalid)
  =/  signed=spend-1:v1:t  (sign:spend-1:v1:t +.invalid s:default-keys-1:h)
  =/  pinned=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 signed]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  height=page-number:t  +(~(height get:page:t tip))
  =/  bodies=(list raw-tx:t)  ~[duplicate pinned]
  ?>  %+  levy  bodies
      |=  body=raw-tx:t
      =/  built=tx:t  (new:tx:t body height)
      ?&  (validate:raw-tx:t body)
          !(validate:outputs:t ~(outputs get:tx:t built))
      ==
  =/  candidate=page:t  (make-page-with-txs:v0:h tip ~[id.duplicate id.pinned])
  ?>  ?=(@ -.candidate)
  =.  candidate
    candidate(coinbase (new:v1:coinbase-split:t (add 768 (emission-calc:coinbase:t height)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`candidate)
  =^  requested  nockchain  (pok:h [%fact %0 %heard-block proven] nockchain)
  =/  ids  (filter-request-tx-effects:h requested)
  ?>  ?&((~(has z-in:zoon ids) id.duplicate) (~(has z-in:zoon ids) id.pinned))
  =/  before  ~(con k-by:h nockchain)
  =^  first  nockchain  (pok:h [%fact %0 %heard-tx duplicate] nockchain)
  =^  second  nockchain  (pok:h [%fact %0 %heard-tx pinned] nockchain)
  (expect-eq !>([~ ~ %.y]) !>([first second =(before ~(con k-by:h nockchain))]))
::::
::  Mine a real output under an OR lock, then spend a complete FULL leaf.
::  The harness target and proof length are reduced; signatures are real.
++  test-v1-mempool-full-multibranch-axis-after-bythos
  =+  [nockchain honest bad]=setup-v1-stub-axis-pair
  ?>  ?=(@ -.honest)
  =/  [nam=nname:t original=spend:v1:t]
    (snag 0 ~(tap z-by:zoon spends.honest))
  ?>  ?=(%1 -.original)
  =/  left  (make-pkh-from-sig:spend-condition:t p:default-keys-1:h)
  =/  right  (make-pkh-from-sig:spend-condition:t p:default-keys-2:h)
  =/  multi=lock:t  [%2 [form.left form.right]]
  =/  root=hash:t  (hash:lock:t multi)
  =/  deposit-sp=spend-1:v1:t  +.original
  =/  sed=seed:v1:t  (snag 0 ~(tap z-in:zoon seeds.deposit-sp))
  =.  deposit-sp
    deposit-sp(seeds (~(put z-in:zoon *seeds:v1:t) sed(lock-root root)))
  =.  deposit-sp  (sign:spend-1:v1:t deposit-sp s:default-keys-1:h)
  =/  deposit=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 deposit-sp]))
  ?>  (validate:raw-tx:t deposit)
  =/  parent=page:t  ~(tip-page k-by:h nockchain)
  =/  block=page:t  (stub-axis-child parent id.deposit)
  =^  deposit-effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx deposit] nockchain)
  =^  block-effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block block] nockchain)
  ?>  =(~(digest get:page:t block) ~(heaviest-block k-by:h nockchain))
  =/  built=tx:t  (new:tx:t deposit ~(height get:page:t block))
  =/  outs=outputs:t  ~(outputs get:tx:t built)
  ?>  ?=(%1 -.outs)
  =/  output=output:t  (snag 0 ~(tap z-in:zoon +.outs))
  =/  output-note=nnote:t  ~(note get:output:t output)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t  (~(got h-by:h bal) ~(name get:nnote:t output-note))
  ?>  ?=(@ -.coin)
  ?>  (gte +(~(height get:page:t block)) bythos-phase:t)
  =/  proof=lock-merkle-proof-full:v1:t
    (build-lock-merkle-proof-full:lock:t multi 1)
  ?>  (gth axis.proof 1)
  =/  sed=seed:v1:t
    (make-seed:v1:h root (sub assets.coin 256) (hash:nnote:t coin))
  =/  sp=spend-1:v1:t
    (new:spend-1:v1:t (~(put z-in:zoon *seeds:v1:t) sed) 256)
  =/  wit=witness:t  *witness:t
  =.  sp  sp(witness wit(lmp proof))
  =.  sp  (sign:spend-1:v1:t sp s:default-keys-1:h)
  =/  nam=nname:t  ~(name get:nnote:t coin)
  =/  raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 sp]))
  =/  changed=spend-1:v1:t
    sp(witness witness.sp(lmp proof(axis +(axis.proof))))
  =/  changed-raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 changed]))
  ?>  !=(id.raw id.changed-raw)
  ?>  (based:raw-tx:t raw)
  ?>  (validate:raw-tx:t raw)
  ?>  (valid-stub-axes:raw-tx:t raw)
  =^  admitted=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] nockchain)
  ?>  (~(check-excluded k-by:h nockchain) id.raw)
  ?>  (~(has z-in:zoon (filter-heard-tx-effects:h admitted)) raw)
  =/  next=page:t  (stub-axis-child block id.raw)
  =^  mined=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block next] nockchain)
  ?>  =(~(digest get:page:t next) ~(heaviest-block k-by:h nockchain))
  ?>  =(`raw (~(get-bnb-raw-tx k-by:h nockchain) id.raw))
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
::::
::  Preserve the real kernel and production fund routing constants. Add a mature
::  fund-named note to the tip balance; ordinary keys still sign the honest tx.
++  setup-empty-fund-witness
  ^-  [_nockchain:h raw-tx:t raw-tx:t]
  =+  [nockchain honest]=(setup-v1-spendable-tx 256)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  coin=nnote:t  (get-coinbase-from-balance:v1:h tip bal)
  ?>  ?=(@ -.coin)
  =/  fund=nnote:t
    coin(name [fund-note-firstname:t +.name.coin], origin-page 0)
  =/  nam=nname:t  ~(name get:nnote:t fund)
  =.  bal  (~(put h-by:h bal) nam fund)
  =/  con  ~(con k-by:h nockchain)
  =.  balance.con
    (~(put h-by:h balance.con) ~(digest get:page:t tip) bal)
  =.  nockchain  (~(with-con k-by:h nockchain) con)
  =/  sed=seed:v1:t
    (make-seed:v1:h *hash:t (sub assets.fund 256) (hash:nnote:t fund))
  =/  sp=spend-1:v1:t
    %*  .  *spend-1:v1:t
      seeds  (~(put z-in:zoon *seeds:v1:t) sed)
      fee    256
    ==
  =.  witness.sp
    witness.sp(lmp [%full ~ 1 [*hash:t ~]])
  =/  raw=raw-tx:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 sp]))
  ?>  ?=([~ *] ((soft cause:h) [%fact %0 %heard-tx raw]))
  =/  tac=tx-acc:t  (new:tx-acc:t `bal +(~(height get:page:t tip)))
  =/  res  (dispatch:tx-acc:t tac raw)
  ?>  ?=(%.n -.res)
  ?>  =(%v1-spend-1-lock-failed p.res)
  [nockchain raw honest]
:::
++  test-v1-mempool-empty-fund-full-witness-recovery
  =+  [nockchain raw honest]=setup-empty-fund-witness
  =/  id=tx-id:t  ~(id get:raw-tx:t raw)
  =^  rejected=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  !(~(has-raw-tx k-by:h nockchain) id)
  ?>  !(~(has-excluded k-by:h nockchain) id)
  ?>  !(~(has z-in:zoon (filter-heard-tx-effects:h rejected)) raw)
  =^  accepted=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx honest] nockchain)
  =/  honest-id=tx-id:t  ~(id get:raw-tx:t honest)
  ;:  weld
    (expect-eq !>(%.y) !>((~(check-excluded k-by:h nockchain) honest-id)))
    (expect-eq !>(%.y) !>((~(has z-in:zoon (filter-heard-tx-effects:h accepted)) honest)))
  ==
:::
++  test-v1-pending-empty-fund-full-witness-recovery
  =+  [nockchain raw honest]=setup-empty-fund-witness
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  id=tx-id:t  ~(id get:raw-tx:t raw)
  =/  block=page:t
    =/  candidate=page:t  (make-page-with-txs:v0:h tip ~[id])
    ?>  ?=(@ -.candidate)
    candidate(coinbase (new:v1:coinbase-split:t (add 256 (emission-calc:coinbase:t ~(height get:page:t candidate))) default-keys-1-share-v1:h))
  ::  Keep the v1 refinement local to coinbase construction. The proving gate
  ::  and subsequent kernel events consume the facade's full page union.
  =/  proven=page:t  (prove-page:h `page:t`block)
  =/  bid=block-id:t  ~(digest get:page:t proven)
  =^  requested=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-block proven] nockchain)
  ?>  (~(has-pending-block k-by:h nockchain) bid)
  ?>  (~(has z-in:zoon (filter-request-tx-effects:h requested)) id)
  =^  rejected=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  =(~(digest get:page:t tip) ~(heaviest-block k-by:h nockchain))
  ?>  !(~(has-pending-block k-by:h nockchain) bid)
  ::  A later honest transaction and block both make progress on the same node.
  =^  accepted=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx honest] nockchain)
  ?>  (~(check-excluded k-by:h nockchain) ~(id get:raw-tx:t honest))
  =^  pages  nockchain  (add-n-pages-integration:h tip 1 nockchain)
  (expect-eq !>(3) !>(~(heaviest-chain-height k-by:h nockchain)))
::
:::  Operator re-submission over grpc (`nockchain-wallet send-tx`) of an
:::  already-held tx re-gossips immediately.
++  test-v1-mempool-grpc-resend-re-gossips
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  =/  =cause:h  [%fact %0 %heard-tx raw]
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  ::  first submission: a new tx, so it is accepted and gossiped
  =^  effs-1=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h cause nockchain)
  ::  we now hold it, so the resend takes the already-seen branch
  ?>  (~(has-raw-tx k-by:h nockchain) tx-id)
  ::  resend over the same grpc wire: must gossip again
  =^  effs-2=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h cause nockchain)
  %+  expect-eq
    !>([%.y %.y %.y])
  !>  :*  (~(has z-in:zoon (filter-heard-tx-effects:h effs-1)) raw)
          (~(has z-in:zoon (filter-heard-tx-effects:h effs-2)) raw)
          ::  still in the mempool, and never double-added
          (~(has-raw-tx k-by:h nockchain) tx-id)
      ==
::
:::  Peer-origin duplicates do not re-gossip. This terminates gossip loops.
++  test-v1-mempool-peer-resend-does-not-re-gossip
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  =/  =cause:h  [%fact %0 %heard-tx raw]
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  ::  first time we hear it from a peer: new tx, accepted and gossiped onward
  =^  effs-1=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h cause nockchain)
  ?>  (~(has-raw-tx k-by:h nockchain) tx-id)
  ::  peer sends it again: we must stay silent
  =^  effs-2=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h cause nockchain)
  %+  expect-eq
    !>([%.y %.n %.y])
  !>  :*  (~(has z-in:zoon (filter-heard-tx-effects:h effs-1)) raw)
          (~(has z-in:zoon (filter-heard-tx-effects:h effs-2)) raw)
          (~(has-raw-tx k-by:h nockchain) tx-id)
      ==
:::
::  First acceptance carries a source only for that effect. Local resubmission
::  remains an independent announcement after a peer duplicate.
++  test-v1-mempool-first-peer-source-and-local-resend
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  =/  =cause:h  [%fact %0 %heard-tx raw]
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  ?>  !(~(has-raw-tx k-by:h nockchain) tx-id)
  =^  effs-1=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h cause nockchain)
  ?>  (~(has-raw-tx k-by:h nockchain) tx-id)
  =/  initial-gossip=(list effect:h)
    (skim effs-1 |=(e=effect:h ?=(%gossip -.e)))
  ?>  =(1 (lent initial-gossip))
  =/  initial=effect:h  (snag 0 initial-gossip)
  ?>  ?=(%gossip -.initial)
  ?>  =(context.initial [%peer %initial-acceptance [~ 'peer']])
  ?>  =(p.initial [%0 %heard-tx raw])
  =^  duplicate-effs=(list effect:h)  nockchain
    (pok-on-wire:h `path`/poke/libp2p/1/gossip/peer-id/other cause nockchain)
  ?>  =(~ (skim duplicate-effs |=(e=effect:h ?=(%gossip -.e))))
  =^  local-effs=(list effect:h)  nockchain
    (pok-on-wire:h grpc-wire:h cause nockchain)
  =/  local-gossip=(list effect:h)
    (skim local-effs |=(e=effect:h ?=(%gossip -.e)))
  ?>  =(1 (lent local-gossip))
  =/  local=effect:h  (snag 0 local-gossip)
  ?>  ?=(%gossip -.local)
  %+  expect-eq
    !>([[%local %local-resend ~] [%0 %heard-tx raw] %.y])
  !>  [context.local p.local (~(has-raw-tx k-by:h nockchain) tx-id)]

::::  Only recent chain progress re-announces retained mempool transactions.
++  test-v1-mempool-new-heaviest-regossips-retained-tx
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  =/  tx-id=tx-id:t  ~(id get:raw-tx:t raw)
  =^  effs-1=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  (~(has-raw-tx k-by:h nockchain) tx-id)
  =^  timer-effs=(list effect:h)  nockchain
    (pok:h [%command %timer ~] nockchain)
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  next=page:t  (prove-page:h (make-empty-page:h tip))
  ::  Replay the same proved child after the relay window. A historical
  ::  acceptance must retain the spend and still advance the selected tip.
  =/  ov=ovum:h  (build-ovum:h [%fact %0 %heard-block next])
  =/  accept-after
    |=  age=@
    =/  at=@da  (lsh [0 64] (add ~(timestamp get:page:t next) age))
    =^  effects=(list *)  nockchain
      =<  [- +(desk-hash.outer [~ *@uvI])]
      (poke:nockchain *@ ov(now.input at))
    [;;((list effect:h) effects) nockchain]
  =+  [historical old-node]=(accept-after 86.401)
  ?>  !(~(has z-in:zoon (filter-heard-tx-effects:h historical)) raw)
  ?>  (~(has-raw-tx k-by:h old-node) tx-id)
  ?>  =(~(digest get:page:t next) ~(digest get:page:t ~(tip-page k-by:h old-node)))
  =+  [block-effs live-node]=(accept-after 86.400)
  =/  tx-gossips=(list effect:h)
    %+  skim  block-effs
    |=  e=effect:h
    ?.  ?=(%gossip -.e)  %.n
    ?=(%heard-tx -.data.p.e)
  ?>  =(1 (lent tx-gossips))
  =/  retained=effect:h  (snag 0 tx-gossips)
  ?>  ?=(%gossip -.retained)
  ?>  =(context.retained [%chain %new-head ~])
  %+  expect-eq
    !>([%.y %.n %.y %.y])
  !>  :*  (~(has z-in:zoon (filter-heard-tx-effects:h effs-1)) raw)
          (~(has z-in:zoon (filter-heard-tx-effects:h timer-effs)) raw)
          (~(has z-in:zoon (filter-heard-tx-effects:h block-effs)) raw)
          (~(has-raw-tx k-by:h live-node) tx-id)
      ==
::
::  +stripped: .sed with its output-source cleared, for hashing a seed set
::  the way +build-outputs does
++  stripped
  |=  sed=seed:v1:t
  ^-  seed:v1:t
  sed(output-source ~)
::
::  +signed-spend: a spend-1 of .coin carrying .seds and .fee, signed with
::  the coin's coinbase keys against its own lock
++  signed-spend
  |=  $:  coin=nnote:t
          in-root=hash:t
          in-sc=spend-condition:v1:t
          seds=seeds:v1:t
          fee=coins:t
      ==
  ^-  [nname:t spend-1:v1:t]
  =/  sp1=spend-1:v1:t
    %*  .  *spend-1:v1:t
      witness  *witness:v1:t
      seeds    seds
      fee      fee
    ==
  =/  sig-h=hash:t  (sig-hash:spend-1:v1:t sp1)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  wit=witness:t
    (make-pkh-witness:v1:h in-root in-sc sig-h ~[[s:default-keys-1:h (snag 0 pks)]])
  [~(name get:nnote:t coin) sp1(witness wit)]
::
::  +test-v1-mempool-accept-pinned-merged-output: the outputs check must not
::  over-reject. two spends pay the same lock root and every seed pins the
::  source of the merged output they form together -- the shape the wallet
::  emits for a deposit split across input notes (+pin-deposit-sources).
::  This transaction is mineable, and admission takes it.
++  test-v1-mempool-accept-pinned-merged-output
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain
    (add-n-pages-integration:h genesis 3 nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin-1=nnote:t  (get-coinbase-from-balance:v1:h (snag 1 pages) bal)
  =/  coin-2=nnote:t  (get-coinbase-from-balance:v1:h (snag 2 pages) bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  [in-root=hash:t in-sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h (lent pks) pks)
  =/  [dest-root=hash:t * *]
    (make-pkh-lock:v1:h 1 ~[(snag 0 pks)])
  =/  fee=coins:t  256
  =/  sed-1=seed:v1:t
    (make-seed:v1:h dest-root (sub assets.coin-1 fee) (hash:nnote:t coin-1))
  =/  sed-2=seed:v1:t
    (make-seed:v1:h dest-root (sub assets.coin-2 fee) (hash:nnote:t coin-2))
  ::  every seed paying the root pins the merged set's source
  =/  merged-pin=hash:t
    (hash:seeds:v1:t (~(gas z-in:zoon *seeds:v1:t) ~[(stripped sed-1) (stripped sed-2)]))
  =/  sed-1=seed:v1:t  sed-1(output-source `[merged-pin %.n])
  =/  sed-2=seed:v1:t  sed-2(output-source `[merged-pin %.n])
  =/  [name-1=nname:t spend-1=spend-1:v1:t]
    (signed-spend coin-1 in-root in-sc (~(put z-in:zoon *seeds:v1:t) sed-1) fee)
  =/  [name-2=nname:t spend-2=spend-1:v1:t]
    (signed-spend coin-2 in-root in-sc (~(put z-in:zoon *seeds:v1:t) sed-2) fee)
  =/  raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(gas z-by:zoon *spends:v1:t) ~[[name-1 [%1 spend-1]] [name-2 [%1 spend-2]]]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  cand-height=page-number:t  +(~(height get:page:t tip))
  =/  built=tx:t  (new:tx:t raw cand-height)
  ::  sanity: the pinned merged output validates in the engine, and the
  ::  raw-tx does too
  ?>  (validate:raw-tx:t raw)
  ?>  (validate:outputs:t ~(outputs get:tx:t built))
  =/  waiting=_nockchain:h  nockchain
  =^  effs=(list effect:h)  nockchain
    (pok:h [%fact %0 %heard-tx raw] nockchain)
  ?>  (~(has-raw-tx k-by:h nockchain) id.raw)
  ?>  (~(has-excluded k-by:h nockchain) id.raw)
  ?>  (~(has z-in:zoon (filter-heard-tx-effects:h effs)) raw)
  ::  The same merged pin must also pass body-local pending admission,
  ::  without resolving either input against a different chain context.
  =/  candidate=page:t  (make-page-with-txs:v0:h tip ~[id.raw])
  ?>  ?=(@ -.candidate)
  =.  candidate
    candidate(coinbase (new:v1:coinbase-split:t (add (mul 2 fee) (emission-calc:coinbase:t cand-height)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`candidate)
  =/  bid=block-id:t  ~(digest get:page:t proven)
  =^  requested=(list effect:h)  waiting
    (pok:h [%fact %0 %heard-block proven] waiting)
  ?>  (~(has-pending-block k-by:h waiting) bid)
  ?>  (~(has z-in:zoon (filter-request-tx-effects:h requested)) id.raw)
  =^  accepted=(list effect:h)  waiting
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] waiting)
  ?>  =(bid ~(heaviest-block k-by:h waiting))
  ?>  !(~(has-pending-block k-by:h waiting) bid)
  ?>  =(`raw (~(get-bnb-raw-tx k-by:h waiting) id.raw))
  (expect-eq !>(~) !>(~(consensus-invariants k-by:h waiting)))
::::
::  A %pkh-free (%tim) spend has no signature covering output-source, and
::  +hashable:seed omits output-source. Both ~ and `[src %.n] share an
::  identical tx-id and pass full validation while having different jammed
::  bit-sizes. heard-tx must canonicalize to the minimal-size body so peers
::  cannot be split on max-block-size.
++  test-v1-pkh-free-output-source-size-canonicalization
  =+  [nockchain honest]=(setup-v1-spendable-tx 256)
  ?>  ?=(@ -.honest)
  =/  [nam=nname:t original=spend:v1:t]
    (snag 0 ~(tap z-by:zoon spends.honest))
  ?>  ?=(%1 -.original)
  ::  Create a v1 note locked by a %pkh-free spend-condition (%tim with no bounds).
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  tim-lock=lock:t  tim-sc
  =/  tim-root=hash:t  (hash:lock:t tim-lock)
  =/  dep-sp=spend-1:v1:t  +.original
  =/  dep-sed=seed:v1:t  (snag 0 ~(tap z-in:zoon seeds.dep-sp))
  =.  dep-sp
    dep-sp(seeds (~(put z-in:zoon *seeds:v1:t) dep-sed(lock-root tim-root)))
  =.  dep-sp  (sign:spend-1:v1:t dep-sp s:default-keys-1:h)
  =/  deposit=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 dep-sp]))
  =/  parent=page:t  ~(tip-page k-by:h nockchain)
  =/  dep-block=page:t  (stub-axis-child parent id.deposit)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx deposit] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block dep-block] nockchain)
  ?>  =(~(digest get:page:t dep-block) ~(heaviest-block k-by:h nockchain))
  =/  built-dep=tx:t  (new:tx:t deposit ~(height get:page:t dep-block))
  =/  dep-outs=outputs:t  ~(outputs get:tx:t built-dep)
  ?>  ?=(%1 -.dep-outs)
  =/  tim-note-out=nnote:t
    ~(note get:output:t (snag 0 ~(tap z-in:zoon +.dep-outs)))
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  tim-coin=nnote:t  (~(got h-by:h bal) ~(name get:nnote:t tim-note-out))
  ?>  ?=(@ -.tim-coin)
  ::  Build small (~), bloated (`[src %.n]), and invalid (`[src %.y]) spends with identical tx-id.
  =/  proof=lock-merkle-proof-full:v1:t
    (build-lock-merkle-proof-full:lock:t tim-lock 1)
  =/  small-sed=seed:v1:t
    (make-seed:v1:h tim-root (sub assets.tim-coin 256) (hash:nnote:t tim-coin))
  =/  small-seds=seeds:v1:t  (~(put z-in:zoon *seeds:v1:t) small-sed)
  =/  pin=source:t  [(hash:seeds:v1:t small-seds) %.n]
  =/  bloated-seds=seeds:v1:t
    (~(put z-in:zoon *seeds:v1:t) small-sed(output-source `pin))
  =/  bad-pin-seds=seeds:v1:t
    (~(put z-in:zoon *seeds:v1:t) small-sed(output-source `[p.pin %.y]))
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp proof)
  =/  tim-nam=nname:t  ~(name get:nnote:t tim-coin)
  =/  small-raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) tim-nam [%1 [wit small-seds 256]]))
  =/  bloated-raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) tim-nam [%1 [wit bloated-seds 256]]))
  =/  bad-pin-raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) tim-nam [%1 [wit bad-pin-seds 256]]))
  ?>  !=(small-raw bloated-raw)
  ?>  =(id.small-raw id.bloated-raw)
  ?>  =(id.small-raw id.bad-pin-raw)
  ?>  (validate:raw-tx:t small-raw)
  ?>  (validate:raw-tx:t bloated-raw)
  ?>  (lth ~(size get:raw-tx:t small-raw) ~(size get:raw-tx:t bloated-raw))
  ::  1. Invalid output-source pin on %pkh-free spend must be rejected (never repaired).
  =/  before-bad  ~(con k-by:h nockchain)
  =^  bad-effs=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bad-pin-raw] nockchain)
  ?>  =(before-bad ~(con k-by:h nockchain))
  ?>  =(~ bad-effs)
  ::  2. Mempool admission (is-needed=%.n) rejects bloated-raw without storing or
  ::     marking seen, allowing small-raw to be admitted cleanly afterwards.
  =/  pending-node=_nockchain:h  nockchain
  =/  legacy-node=_nockchain:h  nockchain
  =^  bloat-mem-effs=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bloated-raw] nockchain)
  ?>  =(before-bad ~(con k-by:h nockchain))
  ?>  =(~ bloat-mem-effs)
  =^  effs-1=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx small-raw] nockchain)
  ?>  =(`small-raw (~(get-excluded k-by:h nockchain) id.small-raw))
  ?>  (~(has z-in:zoon (filter-heard-tx-effects:h effs-1)) small-raw)
  =/  next-block=page:t  (stub-axis-child dep-block id.small-raw)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block next-block] nockchain)
  ?>  =(~(digest get:page:t next-block) ~(heaviest-block k-by:h nockchain))
  ::  3. Pending-block path (is-needed=%.y) still rejects bad-pin-raw, while
  ::     accepting and O(N)-canonicalizing valid bloated-raw to small-raw.
  =^  *  pending-node  (pok:h [%fact %0 %heard-block next-block] pending-node)
  ?>  (~(has-pending-block k-by:h pending-node) ~(digest get:page:t next-block))
  =/  before-pending-bad  ~(con k-by:h pending-node)
  =^  *  pending-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bad-pin-raw] pending-node)
  ?>  =(before-pending-bad ~(con k-by:h pending-node))
  =^  *  pending-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bloated-raw] pending-node)
  ?>  =(~(digest get:page:t next-block) ~(heaviest-block k-by:h pending-node))
  ?>  =(`small-raw (~(get-bnb-raw-tx k-by:h pending-node) id.small-raw))
  ::  4. Simulate pre-upgrade node already storing bloated-raw: receiving small-raw shrinks it.
  =/  con-legacy  ~(con k-by:h legacy-node)
  =.  raw-txs.con-legacy
    (~(put h-by:h raw-txs.con-legacy) id.bloated-raw [bloated-raw ~(height get:page:t dep-block)])
  =.  excluded-txs.con-legacy
    (~(put h-in:h excluded-txs.con-legacy) id.bloated-raw)
  =.  spent-by.con-legacy
    (~(put h-ju:h spent-by.con-legacy) tim-nam id.bloated-raw)
  =.  legacy-node  (~(with-con k-by:h legacy-node) con-legacy)
  ?>  =(`bloated-raw (~(get-excluded k-by:h legacy-node) id.small-raw))
  =^  *  legacy-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx small-raw] legacy-node)
  ;:  weld
    (expect-eq !>(`small-raw) !>((~(get-excluded k-by:h legacy-node) id.small-raw)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h pending-node)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h legacy-node)))
  ==
::::
::  Pre-ai-pow-activation-height (height < 126.000) v1 spends skip parent-hash
::  checks, so two spends can emit seeds identical except for output-source.
::  canonicalize-raw-tx must NOT strip output-source if doing so would collapse
::  distinct cross-spend seeds in build-outputs and break validate:outputs.
++  test-v1-canonicalize-preserves-cross-spend-dedup-outputs
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain  (add-n-pages-integration:h genesis 3 nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin-1=nnote:t  (get-coinbase-from-balance:v1:h (snag 1 pages) bal)
  =/  coin-2=nnote:t  (get-coinbase-from-balance:v1:h (snag 2 pages) bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  [in-root=hash:t in-sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h (lent pks) pks)
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  tim-lock=lock:t  tim-sc
  =/  tim-root=hash:t  (hash:lock:t tim-lock)
  ::  Create two distinct %tim-locked notes with equal assets.
  =/  fee=coins:t  256
  =/  gift-each=coins:t  (sub assets.coin-1 fee)
  =/  dep-s1=seed:v1:t  (make-seed:v1:h tim-root gift-each (hash:nnote:t coin-1))
  =/  dep-s2=seed:v1:t  (make-seed:v1:h tim-root gift-each (hash:nnote:t coin-2))
  =/  [nam-1=nname:t sp-1=spend-1:v1:t]
    (signed-spend coin-1 in-root in-sc (~(put z-in:zoon *seeds:v1:t) dep-s1) fee)
  =/  [nam-2=nname:t sp-2=spend-1:v1:t]
    (signed-spend coin-2 in-root in-sc (~(put z-in:zoon *seeds:v1:t) dep-s2) fee)
  =/  dep-tx-1=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam-1 [%1 sp-1]))
  =/  dep-tx-2=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam-2 [%1 sp-2]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  dep-blk=page:t  (make-page-with-txs:v0:h tip ~[id.dep-tx-1 id.dep-tx-2])
  ?>  ?=(@ -.dep-blk)
  =.  dep-blk
    dep-blk(coinbase (new:v1:coinbase-split:t (add (mul 2 fee) (emission-calc:coinbase:t ~(height get:page:t dep-blk))) default-keys-1-share-v1:h))
  =/  dep-proven=page:t  (prove-page:h `page:t`dep-blk)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx dep-tx-1] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx dep-tx-2] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block dep-proven] nockchain)
  ?>  =(~(digest get:page:t dep-proven) ~(heaviest-block k-by:h nockchain))
  =/  bal-after  ~(get-cur-balance k-by:h nockchain)
  =/  outs-1=outputs:t  ~(outputs get:tx:t (new:tx:t dep-tx-1 ~(height get:page:t dep-proven)))
  =/  outs-2=outputs:t  ~(outputs get:tx:t (new:tx:t dep-tx-2 ~(height get:page:t dep-proven)))
  ?>  &(?=(%1 -.outs-1) ?=(%1 -.outs-2))
  =/  t1=nnote:t
    (~(got h-by:h bal-after) ~(name get:nnote:t ~(note get:output:t (snag 0 ~(tap z-in:zoon +.outs-1)))))
  =/  t2=nnote:t
    (~(got h-by:h bal-after) ~(name get:nnote:t ~(note get:output:t (snag 0 ~(tap z-in:zoon +.outs-2)))))
  ?>  &(?=(@ -.t1) ?=(@ -.t2))
  ::  Spend both t1 and t2 with identical (lock-root, note-data, gift, parent-hash),
  ::  differing ONLY in output-source (~ vs `[src %.n]). Valid pre-126.000!
  =/  proof=lock-merkle-proof-full:v1:t  (build-lock-merkle-proof-full:lock:t tim-lock 1)
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp proof)
  =/  shared-gift=coins:t  (sub assets.t1 fee)
  =/  shared-parent=hash:t  (hash:nnote:t t1)
  =/  s1=seed:v1:t  (make-seed:v1:h tim-root shared-gift shared-parent)
  =/  src=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) s1)) %.n]
  =/  s2=seed:v1:t  s1(output-source `src)
  =/  raw=raw-tx:v1:t
    %-  new:raw-tx:v1:t
    %-  ~(gas z-by:zoon *spends:v1:t)
    :~  [~(name get:nnote:t t1) [%1 [wit (~(put z-in:zoon *seeds:v1:t) s1) fee]]]
        [~(name get:nnote:t t2) [%1 [wit (~(put z-in:zoon *seeds:v1:t) s2) fee]]]
    ==
  =/  cand-h=page-number:t  +(~(height get:page:t dep-proven))
  ?>  (validate:outputs:t ~(outputs get:tx:t (new:tx:t raw cand-h)))
  =/  blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.raw])
  ?>  ?=(@ -.blk)
  =.  blk
    blk(coinbase (new:v1:coinbase-split:t (add (mul 2 fee) (emission-calc:coinbase:t cand-h)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`blk)
  =/  pending-node=_nockchain:h  nockchain
  =/  reject-node=_nockchain:h  nockchain
  =/  missing-id=tx-id:t  (hash-hashable:tip5:t leaf+1)
  =/  pend-blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.raw missing-id])
  ?>  ?=(@ -.pend-blk)
  =.  pend-blk
    pend-blk(coinbase (new:v1:coinbase-split:t (add (mul 2 fee) (emission-calc:coinbase:t cand-h)) default-keys-1-share-v1:h))
  =/  pend-proven=page:t  (prove-page:h `page:t`pend-blk)
  =/  bad-blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.raw])
  ?>  ?=(@ -.bad-blk)
  =.  bad-blk
    bad-blk(coinbase (new:v1:coinbase-split:t 1 default-keys-1-share-v1:h))
  =/  bad-proven=page:t  (prove-page:h `page:t`bad-blk)
  =/  bad-stripped=raw-tx:v1:t
    %-  new:raw-tx:v1:t
    %-  ~(gas z-by:zoon *spends:v1:t)
    :~  [~(name get:nnote:t t1) [%1 [wit (~(put z-in:zoon *seeds:v1:t) s1) fee]]]
        [~(name get:nnote:t t2) [%1 [wit (~(put z-in:zoon *seeds:v1:t) s1) fee]]]
    ==
  ?>  =(id.raw id.bad-stripped)
  ?>  (lth ~(size get:raw-tx:t bad-stripped) ~(size get:raw-tx:t raw))
  ::  1. Pending block keeps raw unchanged; non-matching smaller variant is ignored without replacing.
  =^  *  pending-node  (pok:h [%fact %0 %heard-block pend-proven] pending-node)
  =^  *  pending-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] pending-node)
  =^  pend-effs=(list effect:h)  pending-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bad-stripped] pending-node)
  ::  2. Rejecting a pending block carrying context-valid non-canonical raw evicts
  ::     it (via has-malleable-noncanonical in mempool-admissible) instead of
  ::     injecting it into excluded-txs.
  =^  *  reject-node  (pok:h [%fact %0 %heard-block bad-proven] reject-node)
  =^  *  reject-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] reject-node)
  ::  3. Accepted block keeps raw; later smaller variant short-circuits via in-accepted-block.
  =^  *  nockchain  (pok:h [%fact %0 %heard-block proven] nockchain)
  =^  *  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] nockchain)
  =^  acc-effs=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bad-stripped] nockchain)
  ;:  weld
    (expect-eq !>(~(digest get:page:t proven)) !>(~(heaviest-block k-by:h nockchain)))
    (expect-eq !>(`raw) !>((~(get-bnb-raw-tx k-by:h nockchain) id.raw)))
    (expect-eq !>(%.y) !>(=(~ acc-effs)))
    (expect-eq !>(%.y) !>(=(~ pend-effs)))
    (expect-eq !>(`raw) !>((~(get-bnb-raw-tx k-by:h pending-node) id.raw)))
    (expect-eq !>(~) !>((~(get-excluded k-by:h reject-node) id.raw)))
    (expect-eq !>(~) !>((~(get-bnb-raw-tx k-by:h reject-node) id.raw)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h pending-node)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h reject-node)))
  ==
::::
::  A fund-note-firstname stub LMP omits axis from tx-id hashing; on pending
::  blocks (is-needed=%.y), heard-tx shrinks axis > 1 to axis=1 and leaves
::  axis=0 untouched (never inflating jammed size).
++  test-v1-fund-stub-axis-size-canonicalization
  =+  [nockchain raw honest]=setup-empty-fund-witness
  ?>  ?=(@ -.raw)
  =/  [nam=nname:t sp=spend:v1:t]  (snag 0 ~(tap z-by:zoon spends.raw))
  ?>  ?=(%1 -.sp)
  =/  sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  stub-0=lock-merkle-proof-stub:v1:t  [sc 0 [*hash:t ~]]
  =/  stub-1=lock-merkle-proof-stub:v1:t  [sc 1 [*hash:t ~]]
  =/  stub-big=lock-merkle-proof-stub:v1:t  [sc 0xffff.ffff.0000.0000 [*hash:t ~]]
  =/  sp-0=spend-1:v1:t  +.sp
  =.  lmp.witness.sp-0  stub-0
  =/  sp-1=spend-1:v1:t  +.sp
  =.  lmp.witness.sp-1  stub-1
  =/  sp-big=spend-1:v1:t  +.sp
  =.  lmp.witness.sp-big  stub-big
  =/  raw-0=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 sp-0]))
  =/  raw-1=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 sp-1]))
  =/  raw-big=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 sp-big]))
  ?>  !=(raw-1 raw-big)
  ?>  =(id.raw-0 id.raw-1)
  ?>  =(id.raw-1 id.raw-big)
  ?>  (lth ~(size get:raw-tx:t raw-0) ~(size get:raw-tx:t raw-1))
  ?>  (lth ~(size get:raw-tx:t raw-1) ~(size get:raw-tx:t raw-big))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  missing-id=tx-id:t  (hash-hashable:tip5:t leaf+1)
  =/  cand=page:t  (make-page-with-txs:v0:h tip ~[id.raw-1 missing-id])
  ?>  ?=(@ -.cand)
  =.  cand
    cand(coinbase (new:v1:coinbase-split:t (add 256 (emission-calc:coinbase:t ~(height get:page:t cand))) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`cand)
  =/  zero-node=_nockchain:h  nockchain
  =/  reject-node=_nockchain:h  nockchain
  ::  1. axis > 1 shrinks to axis = 1 on is-needed=%.y, and canonical raw-1
  ::     cannot subsequently be overwritten by smaller non-canonical raw-0.
  =^  *  nockchain  (pok:h [%fact %0 %heard-block proven] nockchain)
  =^  *  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw-big] nockchain)
  =^  downgrade-effs=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw-0] nockchain)
  ::  2. axis = 0 is NOT inflated to axis = 1 on is-needed=%.y.
  =^  *  zero-node  (pok:h [%fact %0 %heard-block proven] zero-node)
  =^  *  zero-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw-0] zero-node)
  ::  3. Rejecting a pending block carrying non-canonical raw-0 evicts it
  ::     instead of injecting it into excluded-txs via mempool-admissible.
  =/  bad-cand=page:t  (make-page-with-txs:v0:h tip ~[id.raw-0])
  ?>  ?=(@ -.bad-cand)
  =.  bad-cand
    bad-cand(coinbase (new:v1:coinbase-split:t 1 default-keys-1-share-v1:h))
  =/  bad-proven=page:t  (prove-page:h `page:t`bad-cand)
  =^  *  reject-node  (pok:h [%fact %0 %heard-block bad-proven] reject-node)
  =^  *  reject-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw-0] reject-node)
  ;:  weld
    (expect-eq !>(`raw-1) !>((~(get-bnb-raw-tx k-by:h nockchain) id.raw-1)))
    (expect-eq !>(%.y) !>(=(~ downgrade-effs)))
    (expect-eq !>(`raw-0) !>((~(get-bnb-raw-tx k-by:h zero-node) id.raw-0)))
    (expect-eq !>(~) !>((~(get-excluded k-by:h reject-node) id.raw-0)))
    (expect-eq !>(~) !>((~(get-bnb-raw-tx k-by:h reject-node) id.raw-0)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h zero-node)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h reject-node)))
  ==
::::
::  A canonical signed transaction with output-source pinned (e.g. bridge
::  deposit/withdrawal) must short-circuit variant replacement immediately when
::  a peer submits a smaller output-source-stripped variant with the same tx-id.
++  test-v1-signed-pinned-variant-short-circuits
  =+  [nockchain raw bad]=(setup-v1-output-source-pair %.y %.n)
  ?>  &(?=(@ -.raw) ?=(@ -.bad))
  ::  Admit valid signed pinned tx (honest has output-source=`, bad has ~)
  =^  *  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx raw] nockchain)
  ?>  =(`raw (~(get-excluded k-by:h nockchain) id.raw))
  ::  Construct strictly smaller invalid variant stripping output-source on signed spend
  =/  stripped-spends=spends:v1:t
    %-  ~(urn z-by:zoon spends.raw)
    |=  [nam=nname:t sp=spend:v1:t]
    ^-  spend:v1:t
    ?>  ?=(%1 -.sp)
    =/  sen=spend-1:v1:t  +.sp
    =.  seeds.sen
      %-  ~(gas z-in:zoon *seeds:v1:t)
      %+  turn  ~(tap z-in:zoon seeds.sen)
      |=(s=seed:v1:t s(output-source ~))
    [%1 sen]
  =/  stripped=raw-tx:v1:t  raw(spends stripped-spends)
  ?>  =(id.raw (compute-id:raw-tx:t stripped))
  ?>  (lth ~(size get:raw-tx:t stripped) ~(size get:raw-tx:t raw))
  =^  effs=(list effect:h)  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx stripped] nockchain)
  ;:  weld
    (expect-eq !>(`raw) !>((~(get-excluded k-by:h nockchain) id.raw)))
    (expect-eq !>(%.y) !>(=(~ effs)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
  ==
::::
::  An off-curve schnorr-pubkey with x == (sig * G).x, y == 0, chal == 1 drives
::  ch-add-unsafe f6-div by zero inside batch-verify. heard-tx must catch the
::  deterministic crash and emit %liar-peer rather than aborting ++poke.
++  test-v1-heard-tx-off-curve-pk-emits-liar-peer
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  ?>  ?=(@ -.raw)
  =/  [nam=nname:t sp=spend:v1:t]  (snag 0 ~(tap z-by:zoon spends.raw))
  ?>  ?=(%1 -.sp)
  =/  sig-atom=@ux  0xfedc.ba98.7654.3210
  =/  resp=a-pt:curve:cheetah:z
    (ch-scal:affine:curve:cheetah:z sig-atom a-gen:curve:cheetah:z)
  =/  bad-pk=schnorr-pubkey:t  [x.resp f6-zero:cheetah:z %.n]
  =/  bad-sig=schnorr-signature:t
    :-  (atom-to-t8:belt-schnorr:cheetah:z 0x1)
    (atom-to-t8:belt-schnorr:cheetah:z sig-atom)
  =/  bad-pkh=pkh-signature:v1:t
    (~(put z-by:zoon *pkh-signature:v1:t) (hash:schnorr-pubkey:t bad-pk) [bad-pk bad-sig])
  =/  bad-sp=spend-1:v1:t  +.sp
  =.  pkh.witness.bad-sp  bad-pkh
  =/  bad-raw=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 bad-sp]))
  ?>  (based:raw-tx:t bad-raw)
  =/  before  ~(con k-by:h nockchain)
  =/  res
    %-  mule
    |.((pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bad-raw] nockchain))
  ?>  ?=(%& -.res)
  ;:  weld
    (expect-eq !>(%.y) !>(=(~[[%liar-peer 'peer' %tx-invalid]] -.p.res)))
    (expect-eq !>(before) !>(~(con k-by:h +.p.res)))
  ==
::::
::  A small shared-DAG note-data bomb (17 seeds sharing lock-root, each with a
::  depth-16 binary cell DAG = 65,536 leaves -> 1,114,130 merged leaves > 2^20)
::  triggers num_of_leaves_jet BAIL_EXIT in meets-min-fee / process:tx-acc.
::  Must NEVER crash ++poke on mempool admission (emitting %liar-peer on real
::  UTXO), on ready-block validation (cleanly rejecting + evicting), or on
::  pending-block rejection / load discard.
++  test-v1-note-data-dag-bomb-no-crash
  =+  [nockchain raw]=(setup-v1-spendable-tx 256)
  ?>  ?=(@ -.raw)
  =/  [nam=nname:t sp=spend:v1:t]  (snag 0 ~(tap z-by:zoon spends.raw))
  ?>  ?=(%1 -.sp)
  ::  Build depth-16 shared DAG T16 (16 cells, 65,536 logical leaves).
  =/  dag=*
    =/  d=@ud  0
    =/  n=*  0
    |-
    ?:  =(16 d)  n
    $(d +(d), n [n n])
  =/  shared-root=hash:t  *hash:t
  =/  keys=(list @tas)
    ~[%a %b %c %d %e %f %g %h %i %j %k %l %m %n %o %p %q]
  =/  bomb-seeds=seeds:v1:t
    =/  ks=(list @tas)  keys
    =/  acc=seeds:v1:t  *seeds:v1:t
    |-
    ?~  ks  acc
    =/  nd=note-data:v1:t  (~(put z-by:zoon *note-data:v1:t) i.ks dag)
    =/  sed=seed:v1:t
      :*  output-source=~
          lock-root=shared-root
          note-data=nd
          gift=1
          parent-hash=*hash:t
      ==
    $(ks t.ks, acc (~(put z-in:zoon acc) sed))
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp [tim-sc 1 [*hash:t ~]])
  =/  bomb=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) nam [%1 [wit bomb-seeds 256]]))
  ?>  (based:raw-tx:t bomb)
  ?>  (valid-stub-axes:raw-tx:t bomb)
  =/  before  ~(con k-by:h nockchain)
  =/  ready-node=_nockchain:h  nockchain
  ::  1. Mempool admission (real UTXO in balance) hits mole-guarded meets-min-fee
  ::     and emits %liar-peer without crashing ++poke.
  =/  mem-res
    %-  mule
    |.((pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bomb] nockchain))
  ?>  ?=(%& -.mem-res)
  ::  2. Ready block carrying bomb catches BAIL_EXIT in validate-page-with-txs
  ::     and rejects/evicts bomb cleanly via mole-guarded mempool-admissible.
  =/  tip=page:t  ~(tip-page k-by:h ready-node)
  =/  cand=page:t  (make-page-with-txs:v0:h tip ~[id.bomb])
  ?>  ?=(@ -.cand)
  =.  cand
    cand(coinbase (new:v1:coinbase-split:t (add 256 (emission-calc:coinbase:t ~(height get:page:t cand))) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`cand)
  =^  *  ready-node  (pok:h [%fact %0 %heard-block proven] ready-node)
  =/  ready-res
    %-  mule
    |.((pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx bomb] ready-node))
  ?>  ?=(%& -.ready-res)
  =/  after-ready  +.p.ready-res
  ;:  weld
    (expect-eq !>(%.y) !>(=(~[[%liar-peer 'peer' %tx-invalid]] -.p.mem-res)))
    (expect-eq !>(before) !>(~(con k-by:h +.p.mem-res)))
    (expect-eq !>(~) !>((~(get-excluded k-by:h after-ready) id.bomb)))
    (expect-eq !>(~) !>((~(get-bnb-raw-tx k-by:h after-ready) id.bomb)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h after-ready)))
  ==
::::
::  A 2-seed %pkh-free spend where stripping anchor seed s1_1 changes treap
::  topology (so all-stripped changes tx-id), while stripping sibling s2_1 ->
::  s2_0 preserves exact treap shape and tx-id. O(N) partial treap stripping
::  must canonicalize tx_big -> tx_small on is-needed=%.y and legacy replace.
++  test-v1-canonicalize-partial-treap-anchor-seed
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain  (add-n-pages-integration:h genesis 3 nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t  (get-coinbase-from-balance:v1:h (snag 1 pages) bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  [in-root=hash:t in-sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h (lent pks) pks)
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  tim-lock=lock:t  tim-sc
  =/  tim-root=hash:t  (hash:lock:t tim-lock)
  =/  fee=coins:t  256
  =/  dep-gift=coins:t  (sub assets.coin fee)
  =/  dep-sed=seed:v1:t  (make-seed:v1:h tim-root dep-gift (hash:nnote:t coin))
  =/  [dep-nam=nname:t dep-sp=spend-1:v1:t]
    (signed-spend coin in-root in-sc (~(put z-in:zoon *seeds:v1:t) dep-sed) fee)
  =/  dep-tx=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) dep-nam [%1 dep-sp]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  dep-blk=page:t  (make-page-with-txs:v0:h tip ~[id.dep-tx])
  ?>  ?=(@ -.dep-blk)
  =.  dep-blk
    dep-blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t ~(height get:page:t dep-blk))) default-keys-1-share-v1:h))
  =/  dep-proven=page:t  (prove-page:h `page:t`dep-blk)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx dep-tx] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block dep-proven] nockchain)
  =/  bal-after  ~(get-cur-balance k-by:h nockchain)
  =/  dep-outs=outputs:t  ~(outputs get:tx:t (new:tx:t dep-tx ~(height get:page:t dep-proven)))
  ?>  ?=(%1 -.dep-outs)
  =/  tim-note=nnote:t
    (~(got h-by:h bal-after) ~(name get:nnote:t ~(note get:output:t (snag 0 ~(tap z-in:zoon +.dep-outs)))))
  ?>  ?=(@ -.tim-note)
  =/  total-gift=coins:t  (sub assets.tim-note fee)
  =/  parent-h=hash:t  (hash:nnote:t tim-note)
  =/  root-a=hash:t  (hash-hashable:tip5:t leaf+11)
  =/  root-b=hash:t  (hash-hashable:tip5:t leaf+22)
  ::  Find a gift split where {s1_1, s2_1} and {s1_1, s2_0} share exact treap
  ::  hash, while all-stripped {s1_0, s2_0} changes treap hash.
  =/  [seds-big=seeds:v1:t seds-small=seeds:v1:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 200)
    =/  g1=coins:t  k
    =/  g2=coins:t  (sub total-gift k)
    =/  s1-0=seed:v1:t  (make-seed:v1:h root-a g1 parent-h)
    =/  s2-0=seed:v1:t  (make-seed:v1:h root-b g2 parent-h)
    =/  src1=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) s1-0)) %.n]
    =/  src2=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) s2-0)) %.n]
    =/  s1-1=seed:v1:t  s1-0(output-source `src1)
    =/  s2-1=seed:v1:t  s2-0(output-source `src2)
    =/  big=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-1])
    =/  sml=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-0])
    =/  all=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-0])
    =/  h-big=hash:t  (hash:seeds:v1:t big)
    ?:  ?&  =(h-big (hash:seeds:v1:t sml))
            !=(h-big (hash:seeds:v1:t all))
            (mor-tip:zoon s1-1 s2-1)
            !(mor-tip:zoon s1-0 s2-1)
        ==
      [big sml]
    $(k +(k))
  =/  proof=lock-merkle-proof-full:v1:t  (build-lock-merkle-proof-full:lock:t tim-lock 1)
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp proof)
  =/  tx-big=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit seds-big fee]]))
  =/  tx-small=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit seds-small fee]]))
  ?>  =(id.tx-big id.tx-small)
  ?>  (lth ~(size get:raw-tx:t tx-small) ~(size get:raw-tx:t tx-big))
  =/  cand-h=page-number:t  +(~(height get:page:t dep-proven))
  =/  blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.tx-big])
  ?>  ?=(@ -.blk)
  =.  blk
    blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t cand-h)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`blk)
  =/  legacy-node=_nockchain:h  nockchain
  ::  1. Pending-block arrival (is-needed=%.y) strips tx-big -> tx-small in O(N).
  =^  *  nockchain  (pok:h [%fact %0 %heard-block proven] nockchain)
  =^  *  nockchain
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-big] nockchain)
  ::  2. Legacy pre-upgrade node holding tx-big shrinks cleanly to tx-small.
  =/  con-legacy  ~(con k-by:h legacy-node)
  =.  raw-txs.con-legacy
    (~(put h-by:h raw-txs.con-legacy) id.tx-big [tx-big ~(height get:page:t dep-proven)])
  =.  excluded-txs.con-legacy
    (~(put h-in:h excluded-txs.con-legacy) id.tx-big)
  =.  spent-by.con-legacy
    (~(put h-ju:h spent-by.con-legacy) ~(name get:nnote:t tim-note) id.tx-big)
  =.  c.internal.outer.legacy-node  con-legacy
  =^  *  legacy-node
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-small] legacy-node)
  ;:  weld
    (expect-eq !>(~(digest get:page:t proven)) !>(~(heaviest-block k-by:h nockchain)))
    (expect-eq !>(`tx-small) !>((~(get-bnb-raw-tx k-by:h nockchain) id.tx-small)))
    (expect-eq !>(`tx-small) !>((~(get-excluded k-by:h legacy-node) id.tx-small)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h nockchain)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h legacy-node)))
  ==
::::
::  Confluence test for the 3-seed non-confluent greedy counterexample:
::  V_111 = {s1_1, s2_1, s3_1} (3 pinned), V_011 = {s1_0, s2_1, s3_1} (2 pinned),
::  and V_100 = {s1_1, s2_0, s3_0} (1 pinned, minimal) all share an identical
::  treap shape and tx-id, while V_000 changes treap topology. Exact O(N) Tree DP
::  must converge V_111, V_011, and V_100 ALL to the unique optimum V_100.
++  test-v1-canonicalize-confluent-3seed-gadget
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain  (add-n-pages-integration:h genesis 3 nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t  (get-coinbase-from-balance:v1:h (snag 1 pages) bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  [in-root=hash:t in-sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h (lent pks) pks)
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  tim-lock=lock:t  tim-sc
  =/  tim-root=hash:t  (hash:lock:t tim-lock)
  =/  fee=coins:t  256
  =/  dep-gift=coins:t  (sub assets.coin fee)
  =/  dep-sed=seed:v1:t  (make-seed:v1:h tim-root dep-gift (hash:nnote:t coin))
  =/  [dep-nam=nname:t dep-sp=spend-1:v1:t]
    (signed-spend coin in-root in-sc (~(put z-in:zoon *seeds:v1:t) dep-sed) fee)
  =/  dep-tx=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) dep-nam [%1 dep-sp]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  dep-blk=page:t  (make-page-with-txs:v0:h tip ~[id.dep-tx])
  ?>  ?=(@ -.dep-blk)
  =.  dep-blk
    dep-blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t ~(height get:page:t dep-blk))) default-keys-1-share-v1:h))
  =/  dep-proven=page:t  (prove-page:h `page:t`dep-blk)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx dep-tx] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block dep-proven] nockchain)
  =/  bal-after  ~(get-cur-balance k-by:h nockchain)
  =/  dep-outs=outputs:t  ~(outputs get:tx:t (new:tx:t dep-tx ~(height get:page:t dep-proven)))
  ?>  ?=(%1 -.dep-outs)
  =/  tim-note=nnote:t
    (~(got h-by:h bal-after) ~(name get:nnote:t ~(note get:output:t (snag 0 ~(tap z-in:zoon +.dep-outs)))))
  ?>  ?=(@ -.tim-note)
  =/  total-gift=coins:t  (sub assets.tim-note fee)
  =/  parent-h=hash:t  (hash:nnote:t tim-note)
  =/  r1=hash:t  (hash-hashable:tip5:t leaf+101)
  =/  r2=hash:t  (hash-hashable:tip5:t leaf+202)
  =/  r3=hash:t  (hash-hashable:tip5:t leaf+303)
  ::  Top limb of a 5-belt Tip5 digest gives uniform ordering in [0, PRIME).
  =/  t-lo=@  0x5555.5555.0000.0000
  =/  t-hi=@  0xaaaa.aaaa.0000.0000
  =/  m-q1=@  0x4000.0000.0000.0000
  =/  m-q2=@  0x8000.0000.0000.0000
  =/  m-q3=@  0xc000.0000.0000.0000
  =/  hi-limb
    |=  d=noun-digest:tip5:z
    ^-  @
    +>+>.d
  ::  Search independently for s1, s2, s3 satisfying the exact gadget inequalities:
  ::  t(s2_*) < t-lo <= t(s1_*) < t-hi <= t(s3_*),
  ::  m(s1_1) < m-q1 <= m(s2_0), m(s3_0) < m-q2 <= m(s1_0) < m-q3 <= m(s2_1), m(s3_1).
  =/  mk-pair
    |=  [rt=hash:t g=coins:t]
    =/  s0=seed:v1:t  (make-seed:v1:h rt g parent-h)
    =/  src=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) s0)) %.n]
    [s0 s0(output-source `src)]
  =/  [g1=coins:t s1-0=seed:v1:t s1-1=seed:v1:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 10.000)
    =+  [a0 a1]=(mk-pair r1 k)
    =/  ta0=@  (hi-limb (tip:zoon a0))
    =/  ta1=@  (hi-limb (tip:zoon a1))
    =/  ma0=@  (hi-limb (double-tip:zoon a0))
    =/  ma1=@  (hi-limb (double-tip:zoon a1))
    ?:  ?&  (gte ta0 t-lo)  (lth ta0 t-hi)
            (gte ta1 t-lo)  (lth ta1 t-hi)
            (lth ma1 m-q1)
            (gte ma0 m-q2)  (lth ma0 m-q3)
        ==
      [k a0 a1]
    $(k +(k))
  =/  [g2=coins:t s2-0=seed:v1:t s2-1=seed:v1:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 10.000)
    =+  [b0 b1]=(mk-pair r2 k)
    =/  tb0=@  (hi-limb (tip:zoon b0))
    =/  tb1=@  (hi-limb (tip:zoon b1))
    =/  mb0=@  (hi-limb (double-tip:zoon b0))
    =/  mb1=@  (hi-limb (double-tip:zoon b1))
    ?:  ?&  (lth tb0 t-lo)  (lth tb1 t-lo)
            (gte mb0 m-q1)  (lth mb0 m-q2)
            (gte mb1 m-q3)
        ==
      [k b0 b1]
    $(k +(k))
  =/  g3=coins:t  (sub total-gift (add g1 g2))
  ::  Vary a small note-data nonce on s3 while keeping exact total-gift conservation.
  =/  [s3-0=seed:v1:t s3-1=seed:v1:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 10.000)
    =/  nd=note-data:v1:t  (~(put z-by:zoon *note-data:v1:t) %n k)
    =/  c0=seed:v1:t  (make-seed:v1:h r3 g3 parent-h)
    =.  note-data.c0  nd
    =/  src=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) c0)) %.n]
    =/  c1=seed:v1:t  c0(output-source `src)
    =/  tc0=@  (hi-limb (tip:zoon c0))
    =/  tc1=@  (hi-limb (tip:zoon c1))
    =/  mc0=@  (hi-limb (double-tip:zoon c0))
    =/  mc1=@  (hi-limb (double-tip:zoon c1))
    ?:  ?&  (gte tc0 t-hi)  (gte tc1 t-hi)
            (gte mc0 m-q1)  (lth mc0 m-q2)
            (gte mc1 m-q3)
        ==
      [c0 c1]
    $(k +(k))
  =/  v111=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-1 s3-1])
  =/  v011=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-1 s3-1])
  =/  v100=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-0 s3-0])
  =/  v000=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-0 s3-0])
  =/  h100=hash:t  (hash:seeds:v1:t v100)
  ?>  =(h100 (hash:seeds:v1:t v111))
  ?>  =(h100 (hash:seeds:v1:t v011))
  ?>  !=(h100 (hash:seeds:v1:t v000))
  =/  proof=lock-merkle-proof-full:v1:t  (build-lock-merkle-proof-full:lock:t tim-lock 1)
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp proof)
  =/  tx-111=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v111 fee]]))
  =/  tx-011=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v011 fee]]))
  =/  tx-100=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v100 fee]]))
  ?>  &(=(id.tx-100 id.tx-111) =(id.tx-100 id.tx-011))
  ?>  (lth ~(size get:raw-tx:t tx-100) ~(size get:raw-tx:t tx-011))
  ?>  (lth ~(size get:raw-tx:t tx-011) ~(size get:raw-tx:t tx-111))
  =/  cand-h=page-number:t  +(~(height get:page:t dep-proven))
  =/  blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.tx-100])
  ?>  ?=(@ -.blk)
  =.  blk
    blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t cand-h)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`blk)
  =/  node-111=_nockchain:h  nockchain
  =/  node-011=_nockchain:h  nockchain
  =/  node-100=_nockchain:h  nockchain
  =/  legacy-011=_nockchain:h  nockchain
  ::  1. V_111 converges to unique global optimum V_100 (NOT greedy V_011).
  =^  *  node-111  (pok:h [%fact %0 %heard-block proven] node-111)
  =^  *  node-111
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-111] node-111)
  ::  2. V_011 ALSO converges to unique global optimum V_100!
  =^  *  node-011  (pok:h [%fact %0 %heard-block proven] node-011)
  =^  *  node-011
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-011] node-011)
  ::  3. V_100 stays V_100.
  =^  *  node-100  (pok:h [%fact %0 %heard-block proven] node-100)
  =^  *  node-100
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-100] node-100)
  ::  4. Legacy node holding V_011 shrinks cleanly to V_100 with zero %liar-peer.
  =/  con-leg  ~(con k-by:h legacy-011)
  =.  raw-txs.con-leg
    (~(put h-by:h raw-txs.con-leg) id.tx-011 [tx-011 ~(height get:page:t dep-proven)])
  =.  excluded-txs.con-leg
    (~(put h-in:h excluded-txs.con-leg) id.tx-011)
  =.  spent-by.con-leg
    (~(put h-ju:h spent-by.con-leg) ~(name get:nnote:t tim-note) id.tx-011)
  =.  c.internal.outer.legacy-011  con-leg
  =^  leg-effs=(list effect:h)  legacy-011
    (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-100] legacy-011)
  ;:  weld
    (expect-eq !>(`tx-100) !>((~(get-bnb-raw-tx k-by:h node-111) id.tx-100)))
    (expect-eq !>(`tx-100) !>((~(get-bnb-raw-tx k-by:h node-011) id.tx-100)))
    (expect-eq !>(`tx-100) !>((~(get-bnb-raw-tx k-by:h node-100) id.tx-100)))
    (expect-eq !>(`tx-100) !>((~(get-excluded k-by:h legacy-011) id.tx-100)))
    (expect-eq !>(%.y) !>(=(~ leg-effs)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-111)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-011)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-100)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h legacy-011)))
  ==
::::
::  Bit-weighted DP confluence test (2-seed equal-count tie, zero note-data):
::  V_11, V_01, and V_10 share exact treap shape and tx-id while V_00 flips,
::  with jam(src1) < jam(src2) so size(V_10) < size(V_01) < size(V_11).
::  All three must converge to V_10 via bit-weighted DP costs.
++  test-v1-canonicalize-weighted-2seed-tie
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain  (add-n-pages-integration:h genesis 3 nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t  (get-coinbase-from-balance:v1:h (snag 1 pages) bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  [in-root=hash:t in-sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h (lent pks) pks)
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  tim-lock=lock:t  tim-sc
  =/  tim-root=hash:t  (hash:lock:t tim-lock)
  =/  fee=coins:t  256
  =/  dep-gift=coins:t  (sub assets.coin fee)
  =/  dep-sed=seed:v1:t  (make-seed:v1:h tim-root dep-gift (hash:nnote:t coin))
  =/  [dep-nam=nname:t dep-sp=spend-1:v1:t]
    (signed-spend coin in-root in-sc (~(put z-in:zoon *seeds:v1:t) dep-sed) fee)
  =/  dep-tx=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) dep-nam [%1 dep-sp]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  dep-blk=page:t  (make-page-with-txs:v0:h tip ~[id.dep-tx])
  ?>  ?=(@ -.dep-blk)
  =.  dep-blk
    dep-blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t ~(height get:page:t dep-blk))) default-keys-1-share-v1:h))
  =/  dep-proven=page:t  (prove-page:h `page:t`dep-blk)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx dep-tx] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block dep-proven] nockchain)
  =/  bal-after  ~(get-cur-balance k-by:h nockchain)
  =/  dep-outs=outputs:t  ~(outputs get:tx:t (new:tx:t dep-tx ~(height get:page:t dep-proven)))
  ?>  ?=(%1 -.dep-outs)
  =/  tim-note=nnote:t
    (~(got h-by:h bal-after) ~(name get:nnote:t ~(note get:output:t (snag 0 ~(tap z-in:zoon +.dep-outs)))))
  ?>  ?=(@ -.tim-note)
  =/  total-gift=coins:t  (sub assets.tim-note fee)
  =/  parent-h=hash:t  (hash:nnote:t tim-note)
  =/  r1=hash:t  (hash-hashable:tip5:t leaf+401)
  =/  r2=hash:t  (hash-hashable:tip5:t leaf+402)
  =/  [v11=seeds:v1:t v01=seeds:v1:t v10=seeds:v1:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 5.000)
    =/  s1-0=seed:v1:t  (make-seed:v1:h r1 k parent-h)
    =/  s2-0=seed:v1:t  (make-seed:v1:h r2 (sub total-gift k) parent-h)
    =/  src1=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) s1-0)) %.n]
    =/  src2=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) s2-0)) %.n]
    =/  s1-1=seed:v1:t  s1-0(output-source `src1)
    =/  s2-1=seed:v1:t  s2-0(output-source `src2)
    =/  t11=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-1])
    =/  t01=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-1])
    =/  t10=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-0])
    =/  t00=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-0])
    =/  h10=hash:t  (hash:seeds:v1:t t10)
    ?:  ?&  =(h10 (hash:seeds:v1:t t11))
            =(h10 (hash:seeds:v1:t t01))
            !=(h10 (hash:seeds:v1:t t00))
            (lth (met 0 (jam [~ src1])) (met 0 (jam [~ src2])))
        ==
      [t11 t01 t10]
    $(k +(k))
  =/  proof=lock-merkle-proof-full:v1:t  (build-lock-merkle-proof-full:lock:t tim-lock 1)
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp proof)
  =/  tx-11=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v11 fee]]))
  =/  tx-01=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v01 fee]]))
  =/  tx-10=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v10 fee]]))
  ?>  &(=(id.tx-10 id.tx-11) =(id.tx-10 id.tx-01))
  ?>  (lth ~(size get:raw-tx:t tx-10) ~(size get:raw-tx:t tx-01))
  ?>  (lth ~(size get:raw-tx:t tx-01) ~(size get:raw-tx:t tx-11))
  =/  cand-h=page-number:t  +(~(height get:page:t dep-proven))
  =/  blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.tx-10])
  ?>  ?=(@ -.blk)
  =.  blk
    blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t cand-h)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`blk)
  =/  node-11=_nockchain:h  nockchain
  =/  node-01=_nockchain:h  nockchain
  =/  node-10=_nockchain:h  nockchain
  =^  *  node-11  (pok:h [%fact %0 %heard-block proven] node-11)
  =^  *  node-11  (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-11] node-11)
  =^  *  node-01  (pok:h [%fact %0 %heard-block proven] node-01)
  =^  *  node-01  (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-01] node-01)
  =^  *  node-10  (pok:h [%fact %0 %heard-block proven] node-10)
  =^  *  node-10  (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-10] node-10)
  ;:  weld
    (expect-eq !>(`tx-10) !>((~(get-bnb-raw-tx k-by:h node-11) id.tx-10)))
    (expect-eq !>(`tx-10) !>((~(get-bnb-raw-tx k-by:h node-01) id.tx-10)))
    (expect-eq !>(`tx-10) !>((~(get-bnb-raw-tx k-by:h node-10) id.tx-10)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-11)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-01)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-10)))
  ==
::::
::  Backref-weighted DP confluence test (3-seed non-tie weight inversion):
::  src2 and src3 appear in s1's note-data so V_011 (2 backref'd pins) is
::  strictly smaller than V_100 (1 fresh pin). V_111, V_100, and V_011 must
::  all converge to V_011 via backref-aware jam bit-weights.
++  test-v1-canonicalize-weighted-3seed-backref
  =+  [nockchain genesis]=init-nockchain:h
  =^  pages  nockchain  (add-n-pages-integration:h genesis 3 nockchain)
  =/  bal  ~(get-cur-balance k-by:h nockchain)
  =/  coin=nnote:t  (get-coinbase-from-balance:v1:h (snag 1 pages) bal)
  =/  pks=(list schnorr-pubkey:t)
    ~(tap z-in:zoon pubkeys.p:default-keys-1:h)
  =/  [in-root=hash:t in-sc=spend-condition:v1:t *]
    (make-coinbase-lock:v1:h (lent pks) pks)
  =/  tim-sc=spend-condition:v1:t  ~[[%tim [[~ ~] [~ ~]]]]
  =/  tim-lock=lock:t  tim-sc
  =/  tim-root=hash:t  (hash:lock:t tim-lock)
  =/  fee=coins:t  1.024
  =/  dep-gift=coins:t  (sub assets.coin fee)
  =/  dep-sed=seed:v1:t  (make-seed:v1:h tim-root dep-gift (hash:nnote:t coin))
  =/  [dep-nam=nname:t dep-sp=spend-1:v1:t]
    (signed-spend coin in-root in-sc (~(put z-in:zoon *seeds:v1:t) dep-sed) fee)
  =/  dep-tx=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) dep-nam [%1 dep-sp]))
  =/  tip=page:t  ~(tip-page k-by:h nockchain)
  =/  dep-blk=page:t  (make-page-with-txs:v0:h tip ~[id.dep-tx])
  ?>  ?=(@ -.dep-blk)
  =.  dep-blk
    dep-blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t ~(height get:page:t dep-blk))) default-keys-1-share-v1:h))
  =/  dep-proven=page:t  (prove-page:h `page:t`dep-blk)
  =^  *  nockchain  (pok:h [%fact %0 %heard-tx dep-tx] nockchain)
  =^  *  nockchain  (pok:h [%fact %0 %heard-block dep-proven] nockchain)
  =/  bal-after  ~(get-cur-balance k-by:h nockchain)
  =/  dep-outs=outputs:t  ~(outputs get:tx:t (new:tx:t dep-tx ~(height get:page:t dep-proven)))
  ?>  ?=(%1 -.dep-outs)
  =/  tim-note=nnote:t
    (~(got h-by:h bal-after) ~(name get:nnote:t ~(note get:output:t (snag 0 ~(tap z-in:zoon +.dep-outs)))))
  ?>  ?=(@ -.tim-note)
  =/  total-gift=coins:t  (sub assets.tim-note fee)
  =/  parent-h=hash:t  (hash:nnote:t tim-note)
  =/  r1=hash:t  (hash-hashable:tip5:t leaf+501)
  =/  r2=hash:t  (hash-hashable:tip5:t leaf+502)
  =/  r3=hash:t  (hash-hashable:tip5:t leaf+503)
  =/  t-lo=@  0x5555.5555.0000.0000
  =/  t-hi=@  0xaaaa.aaaa.0000.0000
  =/  m-q1=@  0x4000.0000.0000.0000
  =/  m-q2=@  0x8000.0000.0000.0000
  =/  m-q3=@  0xc000.0000.0000.0000
  =/  hi-limb
    |=  d=noun-digest:tip5:z
    ^-  @
    +>+>.d
  =/  [g2=coins:t s2-0=seed:v1:t s2-1=seed:v1:t src2=source:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 10.000)
    =/  b0=seed:v1:t  (make-seed:v1:h r2 k parent-h)
    =/  sr=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) b0)) %.n]
    =/  b1=seed:v1:t  b0(output-source `sr)
    =/  tb0=@  (hi-limb (tip:zoon b0))
    =/  tb1=@  (hi-limb (tip:zoon b1))
    =/  mb0=@  (hi-limb (double-tip:zoon b0))
    =/  mb1=@  (hi-limb (double-tip:zoon b1))
    ?:  ?&  (lth tb0 t-lo)  (lth tb1 t-lo)
            (gte mb0 m-q1)  (lth mb0 m-q2)
            (gte mb1 m-q3)
        ==
      [k b0 b1 sr]
    $(k +(k))
  =/  [g3=coins:t s3-0=seed:v1:t s3-1=seed:v1:t src3=source:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 10.000)
    =/  c0=seed:v1:t  (make-seed:v1:h r3 k parent-h)
    =/  sr=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) c0)) %.n]
    =/  c1=seed:v1:t  c0(output-source `sr)
    =/  tc0=@  (hi-limb (tip:zoon c0))
    =/  tc1=@  (hi-limb (tip:zoon c1))
    =/  mc0=@  (hi-limb (double-tip:zoon c0))
    =/  mc1=@  (hi-limb (double-tip:zoon c1))
    ?:  ?&  (gte tc0 t-hi)  (gte tc1 t-hi)
            (gte mc0 m-q1)  (lth mc0 m-q2)
            (gte mc1 m-q3)
        ==
      [k c0 c1 sr]
    $(k +(k))
  =/  g1=coins:t  (sub total-gift (add g2 g3))
  ::  Embed src2 and src3 in s1's note-data so pinning s2/s3 compresses via jam backref.
  =/  [s1-0=seed:v1:t s1-1=seed:v1:t]
    =/  k=@ud  1
    |-
    ?>  (lth k 10.000)
    =/  nd=note-data:v1:t
      (~(gas z-by:zoon *note-data:v1:t) ~[[%a src2] [%b src3] [%n k]])
    =/  a0=seed:v1:t  (make-seed:v1:h r1 g1 parent-h)
    =.  note-data.a0  nd
    =/  sr=source:t  [(hash:seeds:v1:t (~(put z-in:zoon *seeds:v1:t) a0)) %.n]
    =/  a1=seed:v1:t  a0(output-source `sr)
    =/  ta0=@  (hi-limb (tip:zoon a0))
    =/  ta1=@  (hi-limb (tip:zoon a1))
    =/  ma0=@  (hi-limb (double-tip:zoon a0))
    =/  ma1=@  (hi-limb (double-tip:zoon a1))
    ?:  ?&  (gte ta0 t-lo)  (lth ta0 t-hi)
            (gte ta1 t-lo)  (lth ta1 t-hi)
            (lth ma1 m-q1)
            (gte ma0 m-q2)  (lth ma0 m-q3)
        ==
      [a0 a1]
    $(k +(k))
  =/  v111=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-1 s3-1])
  =/  v011=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-1 s3-1])
  =/  v100=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-1 s2-0 s3-0])
  =/  v000=seeds:v1:t  (~(gas z-in:zoon *seeds:v1:t) ~[s1-0 s2-0 s3-0])
  =/  h011=hash:t  (hash:seeds:v1:t v011)
  ?>  =(h011 (hash:seeds:v1:t v111))
  ?>  =(h011 (hash:seeds:v1:t v100))
  ?>  !=(h011 (hash:seeds:v1:t v000))
  =/  proof=lock-merkle-proof-full:v1:t  (build-lock-merkle-proof-full:lock:t tim-lock 1)
  =/  wit=witness:t  *witness:t
  =.  wit  wit(lmp proof)
  =/  tx-111=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v111 fee]]))
  =/  tx-011=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v011 fee]]))
  =/  tx-100=raw-tx:v1:t
    (new:raw-tx:v1:t (~(put z-by:zoon *spends:v1:t) ~(name get:nnote:t tim-note) [%1 [wit v100 fee]]))
  ?>  &(=(id.tx-011 id.tx-111) =(id.tx-011 id.tx-100))
  ?>  (lth ~(size get:raw-tx:t tx-011) ~(size get:raw-tx:t tx-100))
  ?>  (lth ~(size get:raw-tx:t tx-100) ~(size get:raw-tx:t tx-111))
  =/  cand-h=page-number:t  +(~(height get:page:t dep-proven))
  =/  blk=page:t  (make-page-with-txs:v0:h dep-proven ~[id.tx-011])
  ?>  ?=(@ -.blk)
  =.  blk
    blk(coinbase (new:v1:coinbase-split:t (add fee (emission-calc:coinbase:t cand-h)) default-keys-1-share-v1:h))
  =/  proven=page:t  (prove-page:h `page:t`blk)
  =/  node-111=_nockchain:h  nockchain
  =/  node-100=_nockchain:h  nockchain
  =/  node-011=_nockchain:h  nockchain
  =^  *  node-111  (pok:h [%fact %0 %heard-block proven] node-111)
  =^  *  node-111  (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-111] node-111)
  =^  *  node-100  (pok:h [%fact %0 %heard-block proven] node-100)
  =^  *  node-100  (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-100] node-100)
  =^  *  node-011  (pok:h [%fact %0 %heard-block proven] node-011)
  =^  *  node-011  (pok-on-wire:h libp2p-gossip-wire:h [%fact %0 %heard-tx tx-011] node-011)
  ;:  weld
    (expect-eq !>(`tx-011) !>((~(get-bnb-raw-tx k-by:h node-111) id.tx-011)))
    (expect-eq !>(`tx-011) !>((~(get-bnb-raw-tx k-by:h node-100) id.tx-011)))
    (expect-eq !>(`tx-011) !>((~(get-bnb-raw-tx k-by:h node-011) id.tx-011)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-111)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-100)))
    (expect-eq !>(~) !>(~(consensus-invariants k-by:h node-011)))
  ==
--
