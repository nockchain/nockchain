/=  dk  /apps/dumbnet/lib/types
/=  sp  /common/stark/prover
/=  c-transact  /common/tx-engine
/=  dumb-miner  /apps/dumbnet/lib/miner
/=  dumb-derived  /apps/dumbnet/lib/derived
/=  dumb-consensus  /apps/dumbnet/lib/consensus
/=  mine  /common/pow
/=  nv  /common/nock-verifier
/=  zeke  /common/zeke
/=  *  /common/h-zoon
/=  *  /common/wrapper
::
::  Never use c-transact face, always use the lustar `t`
::  alias, otherwise the blockchain constants set in the kernel
::  will not be active.
::
~%  %dumb-inner-lib  ..ut  ~
|%
++  moat  (keep kernel-state:dk)
::  Reconstruct branch-local ASERT metadata from accepted pages.
++  reconstruct-asert-caches
  |=  [migrating=? k=kernel-state:dk]
  ^-  kernel-state:dk
  =/  t  ~(. c-transact constants.k)
  ::  Migrations derive earlier metadata; current state keeps earlier caches.
  ::  Seed scheduled predecessors before propagating their child caches.
  =/  pages=(list [block-id:t local-page:t])
    %-  sort
    :_  |=  [a=[block-id:t local-page:t] b=[block-id:t local-page:t]]
        (lth ~(height get:local-page:t +.a) ~(height get:local-page:t +.b))
    ?:  migrating
      ~(tap h-by blocks.c.k)
    %+  skim  ~(tap h-by blocks.c.k)
    |=  entry=[block-id:t local-page:t]
    (gte ~(height get:local-page:t +.entry) (dec harden-phase:page:t))
  |-
  ?~  pages  k
  =/  pag=page:t  (to-page:local-page:t +.i.pages)
  =/  height=@  ~(height get:page:t pag)
  =/  con  ~(. dumb-consensus c.k d.k constants.k)
  =/  zk-anchor=(unit asert-anchor:dumb-consensus)
    (active-asert-anchor:con %zk +(height))
  =/  ai-anchor=(unit asert-anchor:dumb-consensus)
    (active-asert-anchor:con %ai +(height))
  =?  c.k
      ?&  ?=(^ zk-anchor)
          (gte height (dec activation-height.u.zk-anchor))
      ==
    (~(update-asert-anchor-min-timestamps dumb-consensus c.k d.k constants.k) %zk pag)
  =?  c.k
      ?&  ?=(^ ai-anchor)
          (gte height (dec activation-height.u.ai-anchor))
      ==
    (~(update-asert-anchor-min-timestamps dumb-consensus c.k d.k constants.k) %ai pag)
  ?:  ?|  =(height 0)
          (lth height ai-pow-activation-height.constants.k)
      ==
    $(pages t.pages)
  =/  bid=block-id:t  ~(digest get:page:t pag)
  =?  block-versions.c.k  ?!((~(has h-by block-versions.c.k) bid))
    (~(put h-by block-versions.c.k) bid (pow-artifact-to-proof-version:con (need ~(pow get:page:t pag))))
  =?  d.k
      ?|  (gte height harden-phase:page:t)
          ?!((~(has h-by puzzle-asert-states.d.k) bid))
      ==
    (~(update-puzzle-asert-state dumb-derived d.k constants.k) c.k pag)
  $(pages t.pages)
::
++  verify-page-pow
  |=  [bc=blockchain-constants:c-transact pag=page:c-transact entropy=@]
  ^-  ?
  =/  t  ~(. c-transact bc)
  =/  con  ~(. dumb-consensus *consensus-state:dk *derived-state:dk bc)
  |^
  =/  pow  ~(pow get:page:t pag)
  ?~  pow
    ::  Missing proofs are permitted only by explicit test configuration.
    ?:(check-pow-flag:t %.n %.y)
  ?.  %+  proof-version-valid-at-height:con
        (pow-artifact-to-proof-version:con u.pow)
      ~(height get:page:t pag)
    %.n
  ?.  check-pow-flag:t
    ~>  %slog.[1 'check-pow: check-pow-flag is off, skipping expensive pow check']
    %.y
  ?:  (legacy-v4-proof-artifact:con u.pow)
    %.n
  ?:  ?=([%ai-pow *] u.pow)
    %:  ai-pow-verify:mine
      (ai-pow-proof-rules:page:t ~(height get:page:t pag))
      u.pow
      (block-commitment:page:t pag)
      (merge:bignum:t ~(target get:page:t pag))
    ==
  =/  prf=(unit proof:sp)  ((soft proof:sp) u.pow)
  ?~  prf
    %.n
  ::
  ::  validate that powork puzzle in the proof is correct.
  ?&  (check-pow-puzzle u.prf pag)
      (canonical-pow-proof:dk [~(height get:page:t pag) u.prf])
      ::
      ::  validate the powork. this is done separately since the
      ::  other checks are much cheaper.
      (verify:nv u.prf ~ entropy)
  ==
::
  ++  check-pow-puzzle
    |=  [pow=proof:sp pag=page:t]
    ^-  ?
    ?.  ?&  =(0 read-index.pow)
            =(~ hashes.pow)
        ==
      %.n
    ?:  =((lent objects.pow) 0)
      %.n
    =/  puzzle  (snag 0 objects.pow)
    ?.  ?=(%puzzle -.puzzle)
      %.n
    ?&  =((block-commitment:page:t pag) commitment.puzzle)
        =(pow-len:t len.puzzle)
    ==
  ::
  --
::
++  inner
  ~%  %dumb-inner  ..inner  ~
  |_  k=kernel-state:dk
  +*  min      ~(. dumb-miner m.k d.k constants.k)
      der      ~(. dumb-derived d.k constants.k)
      con      ~(. dumb-consensus c.k d.k constants.k)
      t        ~(. c-transact constants.k)
  ::
  ::  We should be calling the inner kernel load in case of update
  ++  load
    ~/  %load
    ::  use the below for validation of new state upgrades
    ::  |=  untyped-arg=*
    ::  ~>  %slog.[0 leaf+"typing kernel state"]
    ::  =/  arg  ~>  %bout  ;;(load-kernel-state:dk untyped-arg)
    ::  ~>  %slog.[0 leaf+"loading kernel state"]
    ::
    ::  use this for production
    |=  arg=load-kernel-state:dk
    ::  cut
    |^
    ::  each stage is named before it runs so that the %bout durations, which
    ::  print unlabelled, are attributable
    ~>  %slog.[0 'load: begin']
    =/  migrating=?  ?!(?=(%12 -.arg))
    =/  ks=kernel-state:dk
      ~>  %slog.[0 'load: [1/5] state-n-to-12: migrating state to version 12']
      ~>  %bout  (state-n-to-12 arg)
    =.  ks
      ~>  %slog.[0 'load: [2/5] check-chain-storage: checking chain storage']
      ~>  %bout  (check-chain-storage ks)
    =.  k
      ~>  %slog.[0 'load: [3/5] update-constants']
      ~>  %bout  (update-constants ks)
    =.  c.k
      ~>  %slog.[0 'load: [4/5] check-and-repair: validating consensus state']
      ~>  %bout  check-and-repair:con
    =/  repaired=[consensus-state:dk derived-state:dk]
      ~>  %slog.[0 'load: [5/5] repair-orphaned-claims: reconciling orphan transaction claims']
      ~>  %bout  repair-orphaned-claims:con
    =.  c.k  -.repaired
    =.  d.k  +.repaired
    ::  Require fresh admission for pending headers after every load, using
    ::  normal pending rejection to release their dependencies.
    =.  c.k  discard-pending-blocks:con
    ::  Refresh derived schedules and lineage while preserving accepted pages.
    =.  k  (reconstruct-asert-caches migrating k)
    =.  m.k  m.k(candidate-block *page:t, candidate-acc *tx-acc:t)
    =.  m.k  (rebuild-mining-candidate c.k d.k m.k constants.k)
    ~|  %v1-phase-must-be-lte-zk-asert-phase
    ?>  (lte v1-phase.constants.k phase.zk-asert.constants.k)
    ::  The ZK re-pin and the introduction of the AI ASERT are the same event.
    ::  A chain where one has happened and the other has not has no defined
    ::  cross-puzzle regime: one puzzle would be retargeting under the dual
    ::  cadence while the other is not, and +dual-puzzle-phase -- the height from
    ::  which heaviness is priced per puzzle -- would not describe either.
    ~|  %zk-asert-re-pin-and-ai-asert-must-be-simultaneous
    ?>  =(phase.zk-asert-post-ai.constants.k phase.ai-asert.constants.k)
    ::  Each schedule pin anchors at the preceding accepted block. This lets
    ::  every puzzle recover its anchor timestamp through the shared cache.
    ~|  %zk-asert-post-ai-anchor-must-precede-phase
    ?>  =(+(anchor-height.zk-asert-post-ai.constants.k) phase.zk-asert-post-ai.constants.k)
    ~|  %ai-asert-anchor-must-precede-phase
    ?>  =(+(anchor-height.ai-asert.constants.k) phase.ai-asert.constants.k)
    ::  The original Aletheia ZK pin predates the dual puzzle.
    ~|  %zk-asert-phase-must-precede-the-dual-puzzle-phase
    ?>  (lte phase.zk-asert.constants.k dual-puzzle-phase:page:t)
    ::  From +dual-puzzle-phase on, a block's heaviness is the expected work at
    ::  its own target for the puzzle named by its pow artifact. Only the v1
    ::  candidate builder prices the puzzle; the v0 one derives work from the
    ::  target alone. So a v0 page at or above that height could store an
    ::  accumulated-work validation rejects, and no miner could build on the
    ::  chain.
    ~|  %v1-phase-must-be-lte-dual-puzzle-phase
    ?>  (lte v1-phase.constants.k dual-puzzle-phase:page:t)
    ~>  %slog.[0 'load: complete']
    k
    ::  This arm names the current schema and chains every frozen persisted
    ::  payload through its next transition.
    ++  state-n-to-12
      |=  arg=load-kernel-state:dk
      ^-  kernel-state:dk
      ?.  ?=(%12 -.arg)
        ~>  %slog.[0 'load: State upgrade required']
        ?-  -.arg
            ::
          %0  $(arg (state-0-to-1 arg))
          %1  $(arg (state-1-to-2 arg))
          %2  $(arg (state-2-to-3 arg))
          %3  $(arg (state-3-to-4 arg))
          %4  $(arg (state-4-to-5 arg))
          %5  $(arg (state-5-to-6 arg))
          %6  $(arg (state-6-to-7 arg))
          %7  $(arg (state-7-to-8 arg))
          %8  $(arg (state-8-to-9 arg))
          %9  $(arg (state-9-to-10 arg))
          %10  $(arg (state-10-to-11 arg))
          %11  $(arg (state-11-to-12 arg))
        ==
      arg
    ::
    ::  State 10 retains the pages and median timestamps needed to derive the
    ::  current caches. Require readable accepted state, not a policy height.
    ++  state-10-to-11
      |=  arg=kernel-state-10:dk
      ^-  kernel-state-11:dk
      =/  cleaned-c=consensus-state-10:dk
        (reject-post-zoe-pending-pages-10 c.arg)
      =/  current-constants=blockchain-constants:t
        (upgrade-pre-ai-constants constants.arg)
      =/  upgraded=kernel-state-11:dk
        :*  %11
            c=cleaned-c
            a=a.arg
            m=m.arg(candidate-block *page:t, candidate-acc *tx-acc:t)
            d=d.arg
            constants=current-constants
        ==
      =/  accepted-tip-height=(unit page-number:t)
        ?~  heaviest-block.c.arg  ~
        =/  tip-local=(unit local-page:t)
          (~(get h-by blocks.c.arg) u.heaviest-block.c.arg)
        ?~  tip-local  ~
        `~(height get:local-page:t u.tip-local)
      =/  accepted-state-readable=?
        ?~  heaviest-block.c.arg  %.y
        ?=(^ accepted-tip-height)
      =/  min-timestamp-ready=?
        ?~  heaviest-block.c.arg  %.y
        (~(has h-by min-timestamps.c.arg) u.heaviest-block.c.arg)
      ?:  ?&  accepted-state-readable
              min-timestamp-ready
          ==
        upgraded
      ~|  'load: Version-10 state cannot be migrated safely; preserving checkpoint and refusing to boot'
      !!
    ::
    ++  upgrade-pre-ai-constants
      |=  old=blockchain-constants-v1-pre-ai:dk
      ^-  blockchain-constants:t
      =/  current=blockchain-constants:t  *blockchain-constants:t
      :*  v1-phase.old
          bythos-phase.old
          data.old
          base-fee.old
          input-fee-divisor.old
          :*  max-block-size.old
              blocks-per-epoch.old
              target-epoch-duration.old
              update-candidate-interval.old
              max-future-timestamp.old
              min-past-blocks.old
              genesis-target-atom.old
              max-target-atom.old
              check-pow-flag.old
              coinbase-timelock-min.old
              pow-len.old
              max-coinbase-split.old
              first-month-coinbase-min.old
          ==
          :*  asert-phase.old
              asert-anchor-height.old
              asert-anchor-target-atom.old
              asert-ideal-block-time.old
              asert-half-life.old
              asert-anchor-min-timestamp.old
          ==
          zk-asert-post-ai.current
          ai-pow-activation-height.current
          ai-asert.current
      ==
    ++  freeze-pre-ai-constants
      |=  current=blockchain-constants:t
      ^-  blockchain-constants-v1-pre-ai:dk
      :*  v1-phase.current
          bythos-phase.current
          data.current
          base-fee.current
          input-fee-divisor.current
          :*  max-block-size.current
              blocks-per-epoch.current
              target-epoch-duration.current
              update-candidate-interval.current
              max-future-timestamp.current
              min-past-blocks.current
              genesis-target-atom.current
              max-target-atom.current
              check-pow-flag.current
              coinbase-timelock-min.current
              pow-len.current
              max-coinbase-split.current
              first-month-coinbase-min.current
          ==
          phase.zk-asert.current
          anchor-height.zk-asert.current
          anchor-target-atom.zk-asert.current
          ideal-block-time.zk-asert.current
          half-life.zk-asert.current
          anchor-min-timestamp.zk-asert.current
      ==
    ::  State 12 records proof and per-puzzle metadata. The load pipeline
    ::  derives those caches after storage recovery and rebuilds mining work.
    ++  state-11-to-12
      |=  zoe=kernel-state-11:dk
      ^-  kernel-state-12:dk
      =/  new-c=consensus-state-12:dk
        %*  .  *consensus-state-12:dk
          blocks-needed-by                blocks-needed-by.c.zoe
          excluded-txs                    excluded-txs.c.zoe
          spent-by                        spent-by.c.zoe
          pending-blocks                  pending-blocks.c.zoe
          balance                         balance.c.zoe
          txs                             txs.c.zoe
          raw-txs                         raw-txs.c.zoe
          blocks                          blocks.c.zoe
          heaviest-block                  heaviest-block.c.zoe
          min-timestamps                  min-timestamps.c.zoe
          asert-anchor-min-timestamps    asert-anchor-min-timestamps.c.zoe
          epoch-start                     epoch-start.c.zoe
          targets                         targets.c.zoe
          btc-data                        btc-data.c.zoe
          genesis-seal                    genesis-seal.c.zoe
          block-versions                  *(h-map block-id:t proof-version:sp)
        ==
      =/  new-d=derived-state-12:dk
        :*  highest-block-height.d.zoe
            heaviest-chain.d.zoe
            puzzle-asert-states=*(h-map block-id:t puzzle-asert-state:dk)
        ==
      =/  upgraded=kernel-state-12:dk
        :*  %12
            c=new-c
            a=a.zoe
            m=m.zoe(candidate-block *page:t, candidate-acc *tx-acc:t)
            d=new-d
            constants=constants.zoe
        ==
      upgraded
    ::
    ::  upgrade kernel state 9 to kernel state 10 with typed dynamic anchor timestamps
    ++  state-9-to-10
      |=  arg=kernel-state-9:dk
      ^-  kernel-state-10:dk
      =/  new-c=consensus-state-10:dk
        %*  .  *consensus-state-10:dk
          blocks-needed-by                blocks-needed-by.c.arg
          excluded-txs                    excluded-txs.c.arg
          spent-by                        spent-by.c.arg
          pending-blocks                  pending-blocks.c.arg
          balance                         balance.c.arg
          txs                             txs.c.arg
          raw-txs                         raw-txs.c.arg
          blocks                          blocks.c.arg
          heaviest-block                  heaviest-block.c.arg
          min-timestamps                  min-timestamps.c.arg
          asert-anchor-min-timestamps    *(map @tas (h-map block-id:t @))
          epoch-start                     epoch-start.c.arg
          targets                         targets.c.arg
          btc-data                        btc-data.c.arg
          genesis-seal                    genesis-seal.c.arg
        ==
      :*  %10
          c=new-c
          a=a.arg
          m=m.arg
          d=d.arg
          constants=(freeze-pre-ai-constants constants.arg)
      ==

    ::  upgrade kernel state 8 to kernel state 9
    ::    h-zoon replaces the remaining consensus z containers with
    ::    digest-keyed h containers. kernel-state-8 already carries the
    ::    full post-phase-2 constants shape. this migration preserves constants
    ::    and only rewrites consensus container representation.
    ++  state-8-to-9
      |=  arg=kernel-state-8:dk
      ^-  kernel-state-9:dk
      =/  new-c=consensus-state-9:dk
        %*  .  *consensus-state-9:dk
          blocks-needed-by  (zh-jult blocks-needed-by.c.arg)
          excluded-txs      (zh-silt excluded-txs.c.arg)
          spent-by          (zh-jult spent-by.c.arg)
          pending-blocks    (zh-molt pending-blocks.c.arg)
          balance           (zh-balmilt blocks.c.arg balance.c.arg)
          txs               (zh-milt txs.c.arg)
          raw-txs           (zh-molt raw-txs.c.arg)
          blocks            (zh-molt blocks.c.arg)
          heaviest-block    heaviest-block.c.arg
          min-timestamps    (zh-molt min-timestamps.c.arg)
          epoch-start       (zh-molt epoch-start.c.arg)
          targets           (zh-molt targets.c.arg)
          btc-data          btc-data.c.arg
          genesis-seal      genesis-seal.c.arg
        ==
      =/  new-m=mining-state-9:dk
        %*  .  *mining-state-9:dk
          mining           mining.m.arg
          shares           shares.m.arg
          v0-shares        v0-shares.m.arg
          candidate-block  *page:t
          candidate-acc    *tx-acc:t
          next-nonce       next-nonce.m.arg
        ==
      :*  %9
          c=new-c
          a=a.arg
          m=new-m
          d=d.arg
          constants=constants.arg
      ==
    ::
    ::  upgrade kernel state 7 to kernel state 8
    ::    blockchain-constants:v1 gained a sixth asert-* field
    ::    (asert-anchor-min-timestamp) at phase 2 of 014-aletheia.
    ::    kernel-state-7 uses the frozen phase-1 shape (five asert
    ::    fields) so old %7 states still decode; kernel-state-8 uses
    ::    the full post-phase-2 blockchain-constants:v1. we discard
    ::    the old constants noun and let update-constants reseed it
    ::    from *blockchain-constants:t (which now pins the canonical
    ::    mainnet anchor median-of-11).
    ++  state-7-to-8
      |=  arg=kernel-state-7:dk
      ^-  kernel-state-8:dk
      :*  %8
          c=c.arg
          a=a.arg
          ::  discard stale pre-upgrade candidate; miner will rebuild on next tick
          m=m.arg(candidate-block *page:t, candidate-acc *tx-acc:t)
          d=d.arg
          constants=*blockchain-constants:t
      ==
    ::
    ::  upgrade kernel state 6 to kernel state 7
    ::    blockchain-constants:v1 was extended with five ASERT fields in
    ::    the original aletheia phase 1. kernel-state-6 uses
    ::    blockchain-constants-v1-pre-asert (the frozen pre-ASERT shape) so
    ::    that old %6 states can decode cleanly. kernel-state-7 uses the
    ::    phase-1 snapshot of blockchain-constants:v1 (five asert-* fields,
    ::    no asert-anchor-min-timestamp). we discard the old constants and
    ::    let the chained state-7-to-8 upgrade plus update-constants fill
    ::    in current defaults below.
    ++  state-6-to-7
      |=  arg=kernel-state-6:dk
      ^-  kernel-state-7:dk
      ::  guard: refuse if mainnet chain has already crossed ASERT activation.
      ::  replicates is-mainnet logic inline to avoid calling dumb-derived with
      ::  pre-ASERT constants (incompatible type).
      =/  on-mainnet=?
        ?~  genesis-seal.c.arg
          ?^  genesis-id=(~(get z-by heaviest-chain.d.arg) 0)
            =/  genesis  (~(get z-by blocks.c.arg) u.genesis-id)
            ?~  genesis  %.n
            =((hash:page-msg:t ~(msg get:local-page:t u.genesis)) realnet-genesis-msg:dk)
          %.n
        =(realnet-genesis-msg:dk msg-hash.u.genesis-seal.c.arg)
      =/  phase  phase.zk-asert:*blockchain-constants:t
      ?:  &(on-mainnet ?=(^ highest-block-height.d.arg) (gte u.highest-block-height.d.arg phase))
        ~>  %slog.[0 'FATAL: late-upgrade - mainnet chain crossed ASERT activation under pre-ASERT rules']
        !!
      :*  %7
          c=c.arg
          a=a.arg
          ::  discard stale pre-upgrade candidate; miner will rebuild on next tick
          m=m.arg(candidate-block *page:t, candidate-acc *tx-acc:t)
          d=d.arg
          constants=*blockchain-constants-v1-phase-1:dk
      ==
    ::
    ::  upgrade kernel state 5 to kernel state 6
    ++  state-5-to-6
      |=  arg=kernel-state-5:dk
      ^-  kernel-state-6:dk
      =/  new-txs=(z-mip block-id:t tx-id:t tx:t)
        %-  ~(run z-by txs.c.arg)
        |=  tx-map=(z-map tx-id:t tx:v0:t)
        ^-  (z-map tx-id:t tx:t)
        %-  ~(run z-by tx-map)
        |=  tx0=tx:v0:t
        ^-  tx:t
        [%0 tx0]
      =/  new-c=consensus-state-6:dk
        %*  .  *consensus-state-6:dk
          blocks-needed-by  blocks-needed-by.c.arg
          excluded-txs      excluded-txs.c.arg
          spent-by          spent-by.c.arg
          pending-blocks    pending-blocks.c.arg
          balance           balance.c.arg
          raw-txs           raw-txs.c.arg
          blocks            blocks.c.arg
          heaviest-block    heaviest-block.c.arg
          min-timestamps    min-timestamps.c.arg
          epoch-start       epoch-start.c.arg
          targets           targets.c.arg
          btc-data          btc-data.c.arg
          genesis-seal      genesis-seal.c.arg
          txs               new-txs
        ==
      =/  new-m=mining-state-6:dk
        %*  .  *mining-state-6:dk
          mining           mining.m.arg
          shares           *(z-map hash:t @)
          v0-shares        shares.m.arg
          candidate-block  *page:t
          candidate-acc    *tx-acc:t
          next-nonce       next-nonce.m.arg
        ==
      =/  default-constants=blockchain-constants:t  *blockchain-constants:t
      =/  new-constants=blockchain-constants-v1-pre-asert:dk
        :*  v1-phase.default-constants
            bythos-phase.default-constants
            data.default-constants
            base-fee.default-constants
            input-fee-divisor.default-constants
            constants.arg
        ==
      :*  %6
          c=new-c
          a=a.arg
          m=new-m
          d=d.arg
          constants=new-constants
      ==
    ::  upgrade kernel state 4 to kernel state 5
    ++  state-4-to-5
    |=  arg=kernel-state-4:dk
    ^-  kernel-state-5:dk
    |^
      [%5 new-consensus a.arg m.arg d.arg constants.arg]
    ++  new-consensus
      ^-  consensus-state-5:dk
      ~>  %slog.[0 'load: This upgrade may take some time']
      =/  blocks-needed-by=(z-jug tx-id:v0:t block-id:v0:t)
        %-  ~(rep z-by blocks.c.arg)
        |=  [[=block-id:v0:t pag=local-page:v0:t] bnb=(z-jug tx-id:v0:t block-id:v0:t)]
        ^-  (z-jug tx-id:v0:t block-id:v0:t)
        %-  ~(rep z-in tx-ids.pag)
        |=  [=tx-id:v0:t bnb=_bnb]
        ^-  (z-jug tx-id:v0:t block-id:v0:t)
        =+
          ?.  (~(has z-by raw-txs.c.arg) tx-id)
            ~>  %slog.[1 'load: Missing transaction in consensus state. Please alert the developers.']  ~
            ~
        (~(put z-ju bnb) tx-id block-id)
      ~>  %slog.[0 'load: Indexed blocks by transaction id']
      =/  rtx=(z-map tx-id:v0:t *)  raw-txs.c.arg
      =/  bnb=(z-map tx-id:v0:t *)  blocks-needed-by
      =/  excluded-map=(z-map tx-id:v0:t *)  (~(dif z-by rtx) bnb)
      =/  excluded-txs=(z-set tx-id:v0:t)  ~(key z-by excluded-map)
      =+
        ?:  =(*(z-set tx-id:v0:t) excluded-txs)
          ~>  %slog.[0 'load: Consensus state is consistent']  ~
        :: this is only a concern at upgrade time. After the upgrade this is allowed to happen
        =/  log-message
          %-  crip
          "load: ".
          "There are transactions in consensus state which are not included in any block. ".
          "Please inform the developers."
        ~>  %slog.[1 log-message]  ~
      =/  [spent-by=(z-jug nname:v0:t tx-id:v0:t) raw-txs=(z-map tx-id:v0:t [raw-tx:v0:t @])]
        %-  ~(rep z-by raw-txs.c.arg)
        |=  [[=tx-id:v0:t =raw-tx:v0:t] [sb=(z-jug nname:v0:t tx-id:v0:t) rtx=(z-map tx-id:v0:t [raw-tx:v0:t @])]]
        ^-  [(z-jug nname:v0:t tx-id:v0:t) (z-map tx-id:v0:t [raw-tx:v0:t @])]
        =.  sb
          %-  ~(rep z-in (inputs-names:raw-tx:v0:t raw-tx))
          |=  [=nname:v0:t sb=_sb]
          (~(put z-ju sb) nname tx-id)
        =.  rtx  (~(put z-by rtx) tx-id [raw-tx 0])
        [sb rtx]
      ~>  %slog.[0 'load: Indexed transactions by spent notes']
      ~>  %slog.[0 'load: Upgrade state version 4 to version 5 complete']
      =|  pending-blocks=(z-map block-id:v0:t [=page:v0:t heard-at=@])
      [[blocks-needed-by excluded-txs spent-by pending-blocks] c.arg(raw-txs raw-txs)]
    --
    ::  upgrade kernel state 3 to kernel state 4
    ::  (reset pending state)
    ++  state-3-to-4
      |=  arg=kernel-state-3:dk
      ^-  kernel-state-4:dk
      ~>  %slog.[0 'load: State version 3 to version 4']
      =|  p=pending-state-4:dk :: empty pending state
      :: reset candidate block
      ?~  heaviest-block.c.arg
        [%4 c.arg p.arg a.arg m.arg d.arg constants.arg]
      =.  candidate-acc.m.arg
        %-  new:tx-acc:v0:t
        (~(get z-by balance.c.arg) u.heaviest-block.c.arg)
      =.  tx-ids.candidate-block.m.arg  *(z-set tx-id:v0:t)
      [%4 c.arg p a.arg m.arg d.arg constants.arg]
    ::  upgrade kernel-state-2 to kernel-state-3
    ++  state-2-to-3
      |=  arg=kernel-state-2:dk
      ^-  kernel-state-3:dk
      ~>  %slog.[0 'load: State version 2 to version 3']
      =/  raw-txs=(z-map tx-id:v0:t raw-tx:v0:t)
        %-  ~(rep z-by txs.c.arg)
        |=  [[block-id:v0:t m=(z-map tx-id:v0:t tx:v0:t)] n=(z-map tx-id:v0:t raw-tx:v0:t)]
        %-  ~(uni z-by n)
        %-  ~(run z-by m)
        |=  =tx:v0:t
        ^-  raw-tx:v0:t  -.tx
      =/  c=consensus-state-3:dk
        :*  balance.c.arg
            txs.c.arg
            raw-txs
            blocks.c.arg
            heaviest-block.c.arg
            min-timestamps.c.arg
            epoch-start.c.arg
            targets.c.arg
            btc-data.c.arg
            genesis-seal.c.arg
        ==
      [%3 c p.arg a.arg m.arg d.arg constants.arg]
    ::  upgrade kernel-state-1 to kernel-state-2
    ++  state-1-to-2
      |=  arg=kernel-state-1:dk
      ^-  kernel-state-2:dk
      ~>  %slog.[0 'load: State version 0 to version 1']
      [%2 c.arg p.arg a.arg m.arg d.arg constants.arg]
    ::  upgrade kernel-state-0 to kernel-state-1
    ++  state-0-to-1
      |=  arg=kernel-state-0:dk
      ^-  kernel-state-1:dk
      ~>  %slog.[0 'load: State version 0 to version 1']
      =/  d  [*(unit page-number:v0:t) heaviest-chain.d.arg]
      =.  d  (compute-highest blocks.c.arg pending-blocks.p.arg d constants.arg)
      [%1 c.arg p.arg a.arg m.arg d constants.arg]
    ::  compute the highest block (for the 0-1 upgrade)
    ++  compute-highest
      |=  $:  blocks=(z-map block-id:v0:t local-page:v0:t)
              pending=(z-map block-id:v0:t local-page:v0:t)
              derived-state=derived-state-1:dk
              constants=blockchain-constants:v0:t
          ==
      =/  both  (~(uni z-by blocks) pending)
      =/  list  ~(tap z-by both)
      |-  ^-  derived-state-1:dk
      ?~  list  derived-state
      %=  $
        derived-state  (update-highest-ds-1 derived-state height.q.i.list)
        list  t.list
      ==
    ++  update-highest-ds-1
      |=  [ds=derived-state-1:dk height=page-number:t]
      ^+  ds
      ?~  highest-block-height.ds
        %=  ds
          highest-block-height  `height
        ==
      ?:  (gth height u.highest-block-height.ds)
        ds(highest-block-height `height)
      ds
    ::
    ::  ensure constants get updated to defaults set tx-engine core
    ::  unless we are running fakenet, then we do nothing.
    ++  update-constants
      |=  arg=kernel-state:dk
      =/  mainnet=(unit ?)  (~(is-mainnet dumb-derived d.arg constants.arg) c.arg)
      ?~  mainnet
        arg
      ?.  u.mainnet
        arg
      arg(constants *blockchain-constants:t)
    ::
    ::  Candidate construction on load has no wall clock. The accepted parent
    ::  median timestamp supplies the seed that the next event refreshes.
    ++  rebuild-mining-candidate
      |=  $:  con-state=consensus-state:dk
              der-state=derived-state:dk
              cleared-mining=mining-state:dk
              bc=blockchain-constants:t
          ==
      ^-  mining-state:dk
      ?.  mining.cleared-mining  cleared-mining
      ?~  heaviest-block.con-state  cleared-mining
      =/  seed-seconds=(unit @)
        (~(get h-by min-timestamps.con-state) u.heaviest-block.con-state)
      ?~  seed-seconds  cleared-mining
      (~(heard-new-block dumb-miner cleared-mining der-state bc) con-state (lsh 6 u.seed-seconds))
    ::
    ::  Pending Zoe pages use the target regime that state 10 cannot retain.
    ++  reject-post-zoe-pending-pages-10
      |=  c=consensus-state-10:dk
      ^-  consensus-state-10:dk
      =/  stale=(list block-id:t)
        %-  ~(rep h-by pending-blocks.c)
        |=  [[block-id=block-id:t pag=page:t heard-at=@] ids=(list block-id:t)]
        ?:  (gte ~(height get:page:t pag) proof-version-3-start:con)
          [block-id ids]
        ids
      %+  roll  stale
      |=  [block-id=block-id:t current=_c]
      (reject-pending-block-10 current block-id)
    ::
    ++  reject-pending-block-10
      |=  [c=consensus-state-10:dk block-id=block-id:t]
      ^-  consensus-state-10:dk
      ?<  (~(has h-by blocks.c) block-id)
      =/  pag  page:(~(got h-by pending-blocks.c) block-id)
      =.  c
        %-  ~(rep z-in ~(tx-ids get:page:t pag))
        |=  [tx-id=tx-id:t c=_c]
        =.  blocks-needed-by.c  (~(del h-ju blocks-needed-by.c) tx-id ~(digest get:page:t pag))
        =?  excluded-txs.c
            ?&  ?!((~(has h-by blocks-needed-by.c) tx-id))
                (~(has h-by raw-txs.c) tx-id)
            ==
          (~(put h-in excluded-txs.c) tx-id)
        c
      =.  pending-blocks.c  (~(del h-by pending-blocks.c) ~(digest get:page:t pag))
      c
    ::
    ++  check-chain-storage
      |=  arg=kernel-state:dk
      ::  Reject unreadable or partial chain storage without replacing it.
      =/  chain-empty=?
        ?&  =(~ heaviest-block.c.arg)
            =(0 ~(wyt h-by blocks.c.arg))
            =(0 ~(wyt h-by pending-blocks.c.arg))
            =(0 ~(wyt z-by heaviest-chain.d.arg))
        ==
      =/  mainnet=(unit ?)  (~(is-mainnet dumb-derived d.arg constants.arg) c.arg)
      ?~  mainnet
        ?:  chain-empty
          arg
        ~|  'load: Ambiguous nonempty chain has no network identity; preserving state and refusing to boot'
        !!
      =/  genesis-id  (~(get z-by heaviest-chain.d.arg) 0)
      ?~  genesis-id
        ::  A born node may restart while it is still waiting for genesis.
        ::  Preserve that state only when every chain-bearing store is empty;
        ::  a partially stored genesis would otherwise make all retries look
        ::  like duplicates and wedge the node permanently.
        ?:  chain-empty
          arg
        ~|  'load: Chain is missing stored genesis; preserving state and refusing to boot'
        !!
      =/  tip-id  heaviest-block.c.arg
      ?~  tip-id
        ~|  'load: Indexed chain has no heaviest block; preserving state and refusing to boot'
        !!
      =/  tip-local  (~(get h-by blocks.c.arg) u.tip-id)
      ?~  tip-local
        ~|  'load: Heaviest block page is missing; preserving state and refusing to boot'
        !!
      =/  tip-page=page:t  (to-page:local-page:t u.tip-local)
      =/  tip-height=page-number:t  ~(height get:page:t tip-page)
      =/  indexed-tip  (~(get z-by heaviest-chain.d.arg) tip-height)
      ?.  ?&  ?=(^ indexed-tip)
              =(u.indexed-tip u.tip-id)
          ==
        ~|  'load: Heaviest block index is inconsistent; preserving state and refusing to boot'
        !!
      arg
    --
  ::
  ::TODO make referentially transparent by requiring event number in the scry path
  ++  peek
    ~/  %peek
    |=  arg=path
    ^-  (unit (unit *))
    |^
    ~>  %slog.[0 (cat 3 'peek: %' -.arg)]
    =/  =(pole)  arg
    ?+  pole  ~
    ::
        [%mainnet ~]
      `(is-mainnet:der c.k)
    ::
        [%genesis-seal-set ~]
      ``?=(^ genesis-seal.c.k)
    ::  Expose the active blockchain constants so external tools (E2E
    ::  harness, diagnostics) can verify a running node's configuration
    ::  without relying on hardcoded values.
        [%constants ~]
      ``constants.k
    ::
        [%blockchain-constants ~]
      ^-  (unit (unit blockchain-constants:t))
      ``constants.k
    ::
        [%blocks ~]
      ^-  (unit (unit (z-map block-id:t page:t)))
      ``(hz-molt (~(run h-by blocks.c.k) to-page:local-page:t))
    ::
        [%h-blocks ~]
      ^-  (unit (unit (h-map block-id:t page:t)))
      ``(~(run h-by blocks.c.k) to-page:local-page:t)
    ::
        [%transactions ~]
      ^-  (unit (unit (z-mip block-id:t tx-id:t tx:t)))
      ``(hz-milt txs.c.k)
    ::
        [%h-transactions ~]
      ^-  (unit (unit (h-mip block-id:t tx-id:t tx:t)))
      ``txs.c.k
    ::
        [%raw-transactions ~]
      ^-  (unit (unit (z-map tx-id:t [=raw-tx:t heard-at=@])))
      ``(hz-molt raw-txs.c.k)
    ::
        [%h-raw-transactions ~]
      ^-  (unit (unit (h-map tx-id:t [=raw-tx:t heard-at=@])))
      ``raw-txs.c.k
    ::
      :: transactions unneeded by any block
        [%excluded-txs ~]
      ^-  (unit (unit (z-set tx-id:t)))
      ``(hz-silt excluded-txs.c.k)
    ::
      :: transactions unneeded by any block
        [%h-excluded-txs ~]
      ^-  (unit (unit (h-set tx-id:t)))
      ``excluded-txs.c.k
    ::
    ::  For %block, %transaction, %raw-transaction, and %balance scries, the ID is
    ::  passed as a base58 encoded string in the scry path.
        [%block bid=@ ~]
      ^-  (unit (unit page:t))
      :: scry for a validated block (this does not look at pending state)
      =/  block-id  (from-b58:hash:t bid.pole)
      `(bind (~(get h-by blocks.c.k) block-id) to-page:local-page:t)
    ::
        [%elders bid=@ ~]
      ::  get ancestor block IDs up to 24 deep for a given block
      ^-  (unit (unit [page-number:t (list block-id:t)]))
      =/  block-id  (from-b58:hash:t bid.pole)
      =/  elders  (get-elders:con d.k block-id)
      ?~  elders
        [~ ~]
      ``u.elders
    ::
        [%block-transactions bid=@ ~]
      ::  scry for txs included in a validated block
      ^-  (unit (unit (z-map tx-id:t tx:t)))
      :-  ~
      %+  bind
      %-  ~(get h-by txs.c.k)
      (from-b58:hash:t bid.pole)
      hz-molt
    ::
        [%h-block-transactions bid=@ ~]
      ::  scry for txs included in a validated block
      ^-  (unit (unit (h-map tx-id:t tx:t)))
      :-  ~
      %-  ~(get h-by txs.c.k)
      (from-b58:hash:t bid.pole)
    ::
        [%block-transaction bid=@ tid=@ ~]
      ::  scry for a tx that has been included in a validated block
      ^-  (unit (unit tx:t))
      =/  tx-id  (from-b58:hash:t tid.pole)
      =/  block-id  (from-b58:hash:t bid.pole)
      =/  block-txs  (~(get h-by txs.c.k) block-id)
      ?~  block-txs  ~
      =/  maybe-tx  (~(get h-by u.block-txs) tx-id)
      ?~  maybe-tx  ~
      ``u.maybe-tx
    ::
        [%raw-transaction tid=@ ~]
      ::  scry for a raw-tx
      ^-  (unit (unit raw-tx:t))
      :-  ~
      (get-raw-tx:con (from-b58:hash:t tid.pole))
    ::
        [%heavy-txs pag=@ ~]
      ^-  (unit (unit heavy-txs))
      ?~  height=((soft page-number:t) pag.pole)
        ~
      ?~  found=(heavy-txs-at u.height %.y)
        [~ ~]
      ``u.found
    ::
        [%heavy ~]
      ^-  (unit (unit (unit block-id:t)))
      ``heaviest-block.c.k
    ::
        [%heavy-n pag=@ ~]
      ^-  (unit (unit page:t))
      =/  num=(unit page-number:t)
        ((soft page-number:t) pag.pole)
      ?~  num
        ~
      =/  id=(unit block-id:t)
        (~(get z-by heaviest-chain.d.k) u.num)
      ?~  id
        [~ ~]
      `(bind (~(get h-by blocks.c.k) u.id) to-page:local-page:t)
    ::
        [%heaviest-chain ~]
      ::  the tip, not highest-block-height: that is a monotone max over every
      ::  accepted block, side chains included, so it names a height the
      ::  heaviest chain need not have reached.
      ^-  (unit (unit [page-number:t block-id:t]))
      ?~  heaviest-block.c.k
        [~ ~]
      =/  lp=(unit local-page:t)  (~(get h-by blocks.c.k) u.heaviest-block.c.k)
      ?~  lp
        [~ ~]
      %-  some
      %-  some
      [~(height get:local-page:t u.lp) u.heaviest-block.c.k]
    ::
        [%heaviest-chain-map ~]
      ^-  (unit (unit (z-map page-number:t block-id:t)))
      ``heaviest-chain.d.k
    ::
        [%heaviest-chain-blocks-range start=@ end=@ ~]
      (heaviest-chain-blocks-range start.pole end.pole %.y)
    ::
        [%heaviest-chain-blocks-range-no-pow start=@ end=@ ~]
      (heaviest-chain-blocks-range start.pole end.pole %.n)
    ::
        [%desk-hash ~]
      ^-  (unit (unit (unit @uvI)))
      ``desk-hash.a.k
    ::
        [%mining-pubkeys ~]
      ^-  (unit (unit (list [m=@ pks=(list @t)])))
      =/  sigs=(list [m=@ pks=(list @t)])
        %-  ~(rep z-by v0-shares.m.k)
        |=  [[=sig:t *] l=(list [m=@ pks=(list @t)])]
        [(to-b58:sig:t sig) l]
      ``sigs
    ::
        [%balance bid=@ ~]
      ^-  (unit (unit (z-map nname:t nnote:t)))
      :-  ~
      %+  bind
      %-  get-block-balance:con
      (from-b58:hash:t bid.pole)
      hz-molt
    ::
        [%h-balance bid=@ ~]
      ^-  (unit (unit (h-map nname:t nnote:t)))
      :-  ~
      %-  get-block-balance:con
      (from-b58:hash:t bid.pole)
    ::
        [%heaviest-block ~]
      ^-  (unit (unit page:t))
      ?~  heaviest-block.c.k
        [~ ~]
      =/  heaviest-block  (~(get h-by blocks.c.k) u.heaviest-block.c.k)
      ?~  heaviest-block  ~
      ``(to-page:local-page:t u.heaviest-block)
    ::
        [%current-balance ~]
      ^-  (unit (unit (z-map nname:t nnote:t)))
      ?~  heaviest-block.c.k
        [~ ~]
      ?.  (~(has h-by blocks.c.k) u.heaviest-block.c.k)
        [~ ~]
      :-  ~
      %+  bind
      %-  get-block-balance:con
      u.heaviest-block.c.k
      hz-molt
    ::
        [%h-current-balance ~]
      ^-  (unit (unit (h-map nname:t nnote:t)))
      ?~  heaviest-block.c.k
        [~ ~]
      ?.  (~(has h-by blocks.c.k) u.heaviest-block.c.k)
        [~ ~]
      :-  ~
      %-  get-block-balance:con
      u.heaviest-block.c.k
    ::
        [%balance-by-first-name first-name=@t ~]
      ^-  (unit (unit [page-number:t block-id:t (z-map nname:t nnote:t)]))
      =/  first-name=hash:t  (from-b58:hash:t first-name.pole)
      ?~  heaviest-block.c.k
        [~ ~]
      ?~  lp=(~(get h-by blocks.c.k) u.heaviest-block.c.k)
        [~ ~]
      ?~  bal=(get-block-balance:con u.heaviest-block.c.k)
        [~ ~]
      %-  some
      %-  some
      :+  ~(height get:local-page:t u.lp)
        u.heaviest-block.c.k
      %-  ~(rep h-by u.bal)
      |=  [[k=nname:t v=nnote:t] bal=(z-map nname:t nnote:t)]
      ?.  =(~(first-name get:nnote:t v) first-name)
        bal
      (~(put z-by bal) k v)
    ::
        [%balance-by-pubkey key-b58=@t ~]
      ^-  (unit (unit [page-number:t block-id:t (z-map nname:t nnote:t)]))
      =/  pubkey=schnorr-pubkey:t  (from-b58:schnorr-pubkey:t key-b58.pole)
      ?~  heaviest-block.c.k
        [~ ~]
      ?~  lp=(~(get h-by blocks.c.k) u.heaviest-block.c.k)
        [~ ~]
      ?~  bal=(get-block-balance:con u.heaviest-block.c.k)
        [~ ~]
      %-  some
      %-  some
      :+  ~(height get:local-page:t u.lp)
        u.heaviest-block.c.k
      %-  ~(rep h-by u.bal)
      |=  [[k=nname:t v=nnote:t] pub-bal=(z-map nname:t nnote:t)]
      ::  only include v0 notes; v1 notes use lock-roots
      ?.  ?=(^ -.v)
        pub-bal
      ?:  ?&  (~(has z-in pubkeys.sig.v) pubkey)
              |(=(1 m.sig.v) =(1 ~(wyt z-in pubkeys.sig.v)))
          ==
        (~(put z-by pub-bal) k v)
      pub-bal
    ::
        [%heavy-summary ~]
      ^-  (unit (unit [(each (z-set sig:t) (z-set hash:t)) (unit page-summary:t)]))
      ?~  heaviest-block.c.k
        ``[[%& ~(key z-by v0-shares.m.k)] ~]
      =/  heaviest-block  (~(get h-by blocks.c.k) u.heaviest-block.c.k)
      ?~  heaviest-block
        ``[[%& ~(key z-by v0-shares.m.k)] ~]
      ?~  highest-block-height.d.k
        ``[[%& ~(key z-by v0-shares.m.k)] ~]
      ::  before v1-phase: return v0-shares (sigs)
      ::  at or after v1-phase: return shares (hashes)
      =/  keys=(each (z-set sig:t) (z-set hash:t))
        ?:  (gte u.highest-block-height.d.k v1-phase:t)
          [%| ~(key z-by shares.m.k)]
        [%& ~(key z-by v0-shares.m.k)]
      ``[keys `(to-page-summary:page:t (to-page:local-page:t u.heaviest-block))]
    ::
        [%blocks-summary ~]
      ^-  (unit (unit (list [block-id:t page:t])))
      :-  ~
      :-  ~
      %~  tap  z-by
      ^-  (z-map block-id:t page:t)
      %-  hz-molt
      %-  ~(run h-by blocks.c.k)
      |=  lp=local-page:t
      ^-  page:t
      ?^  -.lp  lp(pow ~)
      lp(pow ~)
    ::
        [%tx-accepted tid-b58=@t ~]
      ^-  (unit (unit ?))
      =+  tid=(from-b58:hash:t tid-b58:pole)
      ``(~(has h-by raw-txs.c.k) tid)
    ==
    ::
    +$  heavy-tx  [=tx-id:t =raw-tx:t]
    +$  heavy-txs
      $:  =page-number:t
          =block-id:t
          =page:t
          txs=(list heavy-tx)
      ==
    ::
    ++  heavy-txs-at
      |=  [=page-number:t include-pow=?]
      ^-  (unit heavy-txs)
      ?~  block-id=(~(get z-by heaviest-chain.d.k) page-number)
        ~
      ?~  local-page=(~(get h-by blocks.c.k) u.block-id)
        ~
      =/  to-page
        ?:  include-pow
          to-page:local-page:t
        to-page-no-pow:local-page:t
      =/  =page:t  (to-page u.local-page)
      =/  txs=(list heavy-tx)
        %+  turn  ~(tap z-in ~(tx-ids get:page:t page))
        |=  =tx-id:t
        =/  raw=(unit raw-tx:t)  (get-raw-tx:con tx-id)
        ?^  raw
          [tx-id u.raw]
        =/  stored=tx:t  (~(got h-bi txs.c.k) u.block-id tx-id)
        :-  tx-id
        ?-  -.stored
          %0  raw-tx.stored
          %1  raw-tx.stored
        ==
      `[page-number u.block-id page txs]
    ::
    ++  heaviest-chain-blocks-range
      |=  [start=@ end=@ include-pow=?]
      ^-  (unit (unit (list [page-number:t block-id:t page:t (z-map tx-id:t raw-tx:t)])))
      =/  start-height  ((soft page-number:t) start)
      =/  end-height  ((soft page-number:t) end)
      ?~  start-height  ~
      ?~  end-height  ~
      ?:  (gth u.start-height u.end-height)
        ``~
      =/  result=(list [page-number:t block-id:t page:t (z-map tx-id:t raw-tx:t)])
        =/  height  u.start-height
        |-  ^-  (list [page-number:t block-id:t page:t (z-map tx-id:t raw-tx:t)])
        ?:  (gth height u.end-height)
          ~
        ?~  heavy-txs=(heavy-txs-at height include-pow)
          $(height +(height))
        =/  txs-map=(z-map tx-id:t raw-tx:t)
          %+  roll  txs.u.heavy-txs
          |=  [[=tx-id:t =raw-tx:t] acc=(z-map tx-id:t raw-tx:t)]
          (~(put z-by acc) tx-id raw-tx)
        :-  [height block-id.u.heavy-txs page.u.heavy-txs txs-map]
        $(height +(height))
      ``result
    --
  ::
  ++  poke
    ~/  %poke
    |=  [wir=wire eny=@ our=@ux now=@da dat=*]
    ^-  [(list effect:dk) kernel-state:dk]
    =<  main
    ~%  %dumb-poke  +  ~
    |%
    ++  main
      =/  old-state  m.k
      =/  cause  ((soft cause:dk) dat)
      ?~  cause
        ~>  %slog.[1 [%leaf "Error: badly formatted cause, should never occur."]]
        ~&  ?:(?=([@ @ @ *] dat) [thing=`@t`-.dat ver=`@`+<.dat type=`@t`+>-.dat] %malformed-cause)
        =/  peer-id  (get-peer-id wir)
        ?~  peer-id
          `k
        ~>  %slog.[1 [leaf+"Peer-id found in wire of badly formatted cause, emitting %liar-peer"]]
        [[%liar-peer u.peer-id %invalid-fact]~ k]
      =/  cause  u.cause
      ::~&  "inner dumbnet cause: {<[-.cause -.+.cause]>}"
      =^  effs  k
        ?+    wir  ~|("Unsupported wire: {<wir>}" !!)
            [%poke src=?(%nc %timer %sys %zk-pow-miner %ai-pow-miner %grpc) ver=@ *]
          ::  miner sources: the legacy `%miner` source is split into
          ::  per-puzzle sources (`%zk-pow-miner`, `%ai-pow-miner`) so the
          ::  kernel can route by source as well as by inner pow-variant
          ::  tag (see `pow-variant` in lib/types.hoon). Both miner sources
          ::  share the same command/fact dispatch path here; the inner
          ::  pow-variant tag is what determines which puzzle verifier runs
          ::  on a `%pow` command (see do-pow).
          ?-  -.cause
            %command  (handle-command now eny p.cause)
            %fact     (handle-fact wir eny our now p.cause)
          ==
        ::
           [%poke %libp2p ver=@ typ=?(%gossip %response) %peer-id =peer-id:dk *]
          ?>  ?=(%fact -.cause)
          (handle-fact wir eny our now p.cause)
        ==
      ::  possibly update candidate block for mining
      =^  candidate-changed  m.k  (update-candidate-block:min c.k now)
      :_  k
      ?.  candidate-changed  effs
      =/  version=proof-version:sp
        (height-to-proof-version-legacy:con ~(height get:page:t candidate-block.m.k))
      =/  zk-target  ~(target get:page:t candidate-block.m.k)
      =/  commit  (block-commitment:page:t candidate-block.m.k)
      =/  candidate-height=@  ~(height get:page:t candidate-block.m.k)
      =/  parent-bid=block-id:t  ~(parent get:page:t candidate-block.m.k)
      =/  zk-effect
        ?-  version
          %0  [%mine-zk %0 commit zk-target pow-len:t]
          %1  [%mine-zk %1 commit zk-target pow-len:t]
          %2  [%mine-zk %2 commit zk-target pow-len:t]
          %3  [%mine-zk %3 commit zk-target pow-len:t]
          %4  ~|(%unexpected-v4-ai-in-zk-candidate !!)
          %5  [%mine-zk %5 commit zk-target pow-len:t]
        ==
      ?:  (gte candidate-height ai-pow-activation-height.constants.k)
        =/  ai-cand=page:t  (build-ai-candidate:con candidate-block.m.k shares.m.k)
        =/  ai-commit=block-commitment:t  (block-commitment:page:t ai-cand)
        =/  ai-target  ~(target get:page:t ai-cand)
        [[%mine-ai %4 ai-commit ai-target pow-len:t candidate-height] zk-effect effs]
      [zk-effect effs]
    ::
    ::  +heard-genesis-block: check if block is a genesis block and decide whether to keep it
    ++  heard-genesis-block
      ~/  %heard-genesis-block
      |=  [wir=wire now=@da eny=@ pag=page:t]
      ^-  [(list effect:dk) kernel-state:dk]
      ?:  (check-duplicate-block ~(digest get:page:t pag))
        :: do nothing (idempotency), we already have block
        `k
      ::
      ?~  btc-data.c.k
        ~>  %slog.[1 'heard-genesis-block: Bitcoin block hash not set!']
        !!
      ?.  (check-genesis pag u.btc-data.c.k genesis-seal.c.k)
        ::  is not a genesis block, throw it out and inform the king. note this
        ::  must be a %liar effect since genesis blocks have no powork and are
        ::  thus cheap to make, so we cannot trust their block-id.
        [(liar-effect wir %not-a-genesis-block) k]
      ::  heard valid genesis block
      ~>  %slog.[0 leaf+"heard-genesis-block: Validated genesis block!"]
      (accept-block now eny pag *tx-acc:t)
    ::
    ++  heard-block
      ~/  %heard-block
      |=  [wir=wire now=@da pag=page:t eny=@]
      ^-  [(list effect:dk) kernel-state:dk]
      ::  Reject pages whose parent or digest carries non-based field limbs
      ::  before any h-by lookup (including height-0 genesis) hashes them.
      ?.  ?&  (based:block-id:t ~(parent get:page:t pag))
              (based:block-id:t ~(digest get:page:t pag))
          ==
        :_  k
        (liar-effect wir %page-hash-not-based)
      ?:  =(*page-number:t ~(height get:page:t pag))
        ::  heard genesis block
        ~>  %slog.[0 leaf+"heard-block: Heard genesis block"]
        (heard-genesis-block wir now eny pag)
      ::  Reject a raw proof that claims AI discriminator %4 before digest
      ::  validation reaches the proof-stream hash path.
      =/  legacy-v4=?
        =/  pow=(unit pow-artifact:t)  ~(pow get:page:t pag)
        ?~  pow
          %.n
        (legacy-v4-proof-artifact:con u.pow)
      ?:  legacy-v4
        :_  k
        (liar-effect wir %legacy-v4-proof-artifact)
      ::
      ?~  heaviest-block.c.k
        =/  peer-id=(unit @)  (get-peer-id wir)
        ?~  peer-id
          ::  received block before genesis from source other than libp2p
          `k
        :_  k
        (missing-parent-effects ~(digest get:page:t pag) ~(height get:page:t pag) u.peer-id)
      ::  Once a realnet node has synced at or past harden-phase, pre-harden
      ::  history is finalized by dense checkpoints; reject checkpoint
      ::  mismatches (tracking libp2p sender before %liar-block-id, only after
      ::  check-digest) and ignore other unseen pre-harden blocks without
      ::  running PoW or retaining state.
      ?:  ?&  ?=(^ genesis-seal.c.k)
              =(realnet-genesis-msg:dk msg-hash.u.genesis-seal.c.k)
              (gte ~(height get:local-page:t (~(got h-by blocks.c.k) u.heaviest-block.c.k)) harden-phase:page:t)
              (lth ~(height get:page:t pag) harden-phase:page:t)
              !(check-duplicate-block ~(digest get:page:t pag))
          ==
        ?.  %-  checkpoint-digest-valid:con
            [~(height get:page:t pag) ~(digest get:page:t pag) genesis-seal.c.k]
          ?.  (check-digest:page:t pag)
            :_  k
            (liar-effect wir %page-digest-invalid)
          =/  block-effs=(list effect:dk)
            =/  =(pole)  wir
            ?.  ?=([%poke %libp2p ver=@ typ=?(%gossip %response) %peer-id =peer-id:dk *] pole)
              ~
            [%track %add ~(digest get:page:t pag) peer-id.pole]~
          :_  k
          %+  snoc  block-effs
          [%liar-block-id ~(digest get:page:t pag) %checkpoint-match-failed]
        `k
      ::  if we don't have parent and block claims to be heaviest
      ::  request ancestors to catch up or handle reorg
      ?.  (~(has h-by blocks.c.k) ~(parent get:page:t pag))
        ?:  %+  compare-heaviness:page:t  pag
            (~(got h-by blocks.c.k) u.heaviest-block.c.k)
          =/  peer-id=(unit @)  (get-peer-id wir)
          ?~  peer-id
            ~|("heard-block: Unsupported wire: {<wir>}" !!)
          :_  k
          (missing-parent-effects ~(digest get:page:t pag) ~(height get:page:t pag) u.peer-id)
        ::  received block, don't have parent, isn't heaviest, ignore.
        `k
      ::  yes, we have its parent
      ::
      ::  do we already have this block?
      ?:  (check-duplicate-block ~(digest get:page:t pag))
        :: do almost nothing (idempotency), we already have block
        :: however we *should* tell the runtime we have it
        ~>  %slog.[1 leaf+"heard-block: Duplicate block"]
        :_  k
        [%seen %block ~(digest get:page:t pag) ~]~
      ::
      ::  check to see if the .digest is valid. if it is not, we
      ::  emit a %liar-peer. Most later failures are semantic block failures and
      ::  may use %liar-block-id. A v5 proof suffix is only a witness, however,
      ::  so its failure must remain peer-specific: another envelope with the
      ::  same proof-independent block ID may be valid.
      ?.  (check-digest:page:t pag)
        ~>  %slog.[1 leaf+"heard-block: Digest is not valid"]
        :_  k
        (liar-effect wir %page-digest-invalid)
      ::
      ::  since we know the digest is valid, we want to tell the runtime
      ::  to start tracking that block-id.
      =/  block-effs=(list effect:dk)
        =/  =(pole)  wir
        ?.  ?=([%poke %libp2p ver=@ typ=?(%gossip %response) %peer-id =peer-id:dk *] pole)
          ~
        [%track %add ~(digest get:page:t pag) peer-id.pole]~
      ::
      ::  %liar-block-id only says that anybody who sends us this
      ::  block-id is a liar, but it doesn't (and can't) include the
      ::  peer id. so it gets cross-referenced with the blocks being
      ::  tracked to know who to ban.
      ::
      ::  the crash case is when we get a bad block from the grpc driver or
      ::  from the kernel itself.
      ::
      =/  check-page-without-txs=(reason:dk ~)
        (validate-page-without-txs-da:con pag now)
      ?:  ?=(%.n -.check-page-without-txs)
        ::  block has bad data
        :_  k
        ::  the order here matters since we want to add the block to tracking
        ::  and then ban the peer who sent it. this path replaces %liar-peer
        ::  since its possible for another poke to be processed after %track %add
        ::  but before %liar-block-id, so more peers may be added to tracking
        ::  before %liar-block-id is processed.
        ~&  >>  page-failed+check-page-without-txs
        %+  snoc  block-effs
        [%liar-block-id ~(digest get:page:t pag) +.check-page-without-txs]
      ::
      ?.  (check-pow pag)
        ~>  %slog.[1 leaf+"heard-block: Failed PoW check"]
        =/  pow  (need ~(pow get:page:t pag))
        ?:  =(%5 (pow-artifact-to-proof-version:con pow))
          ::  Do not emit the earlier %track %add or poison this shared block
          ::  ID. The exact v5 envelope failed, not necessarily the semantic
          ::  block represented by object 0.
          :_  k
          (liar-effect wir %failed-pow-witness)
        :_  k
        %+  snoc  block-effs
        [%liar-block-id ~(digest get:page:t pag) %failed-pow-check]
      ::
      ::  tell driver we have seen this block so don't send it back to the kernel again
      =.  block-effs
        [[%seen %block ~(digest get:page:t pag) ~] block-effs]
      ::  stop tracking block id as soon as we verify pow
      =.  block-effs
        %+  snoc  block-effs
        ^-  effect:dk
        [%track %remove ~(digest get:page:t pag)]
      =>  .(c.k `consensus-state:dk`c.k)  ::  tmi
      =^  missing-txs=(list tx-id:t)  c.k
        (add-pending-block:con pag)
      =.  d.k  (update-highest:der ~(height get:page:t pag))
      ?:  !=(missing-txs *(list tx-id:t))
        ~>  %slog.[0 'heard-block: Missing transactions, requesting from peers']
        ::  block has missing txs
        =.  block-effs
          %+  weld  block-effs
          %+  turn  missing-txs
          |=  =tx-id:t
          ^-  effect:dk
          [%request %raw-tx %by-id tx-id]
        :_  k
        ?:  %+  compare-heaviness:page:t  pag
            (~(got h-by blocks.c.k) (need heaviest-block.c.k))
          ~>  %slog.[0 'heard-block: Gossiping new heaviest block (transactions pending validation)']
          :-  [%gossip (gossip-context-for wir %pending-head) %0 %heard-block pag]
          block-effs
        block-effs
      ::
      ::  block has no missing transactions, so we check that its transactions
      ::  are valid
      (process-block-with-txs now eny pag block-effs)
    ::
    ::  +heard-elders: handle response to parent hashes request
    ++  heard-elders
      ~/  %heard-elders
      |=  [wir=wire now=@da oldest=page-number:t ids=(list block-id:t)]
      ^-  [(list effect:dk) kernel-state:dk]
      ::  extract peer ID from wire
      =/  peer-id=(unit @)  (get-peer-id wir)
      ?~  peer-id
        ~|("heard-elders: Unsupported wire: {<wir>}" !!)
      =/  ids-lent  (lent ids)
      ?:  =(0 ids-lent)
        ~>  %slog.[1 'heard-elders: Empty parent hashes list received']
        :_  k
        [%liar-peer u.peer-id %empty-parent-hashes]~
      ?:  (gth ids-lent 24)
        ~>  %slog.[1 'heard-elders: More than 24 parent hashes received']
        :_  k
        [[%liar-peer u.peer-id %more-than-24-parent-hashes]~]
      ?.  ?|  =(oldest *page-number:t)
              =(ids-lent 24)
          ==
        =/  log-message
          %-  crip
          "heard-elders: ".
          "Received parent hashes, but either oldest is genesis ".
          "or exactly 24 parent hashes were received ".
          "(expected less than 24 only if oldest is genesis)"
        ~>  %slog.[1 log-message]
        ::  either oldest is genesis OR we must have received exactly 24 ids
        :_  k
        [[%liar-peer u.peer-id %less-than-24-parent-hashes]~]
      ?.  (levy ids based:block-id:t)
        :_  k
        [[%liar-peer u.peer-id %elder-hash-not-based]~]
      ::
      =/  log-message
        %^  cat  3
          'heard-elders: Received elders starting at height '
        (rsh [3 2] (scot %ui oldest))
      ~>  %slog.[0 log-message]
      ::  find highest block we have in the ancestor list
      =/  latest-known=(unit [=block-id:t =page-number:t])
        =/  height  (dec (add oldest ids-lent))
        |-
        ?~  ids  ~
        ?:  (~(has h-by blocks.c.k) i.ids)
          `[i.ids height]
        ?:  =(height 0)  ~
        $(ids t.ids, height (dec height))
      ?~  latest-known
        ?:  =(oldest *page-number:t)
          ?:  =(~ heaviest-block.c.k)
            ::  request genesis block because we don't have it yet
            :_  k
            [%request %block %by-height *page-number:t]~
          ::  if we have differing genesis blocks, liar
          ~>  %slog.[1 'heard-elders: Received bad response, differing genesis blocks']
          :_  k
          [[%liar-peer u.peer-id %differing-genesis]~]
        ::  request elders of oldest ancestor to catch up faster
        ::  hashes are ordered newest>oldest
        =/  last-id  (rear ids)
        :: extra log to clarify that this is a deep re-org.
        :: we need to handle this case but we hope to never see this
        =/  log-message
          %+  rap  3
          :~  'heard-elders: (DEEP REORG) Requesting oldest ancestor for block '
              (to-b58:hash:t last-id)
              ' at height '
              (rsh [3 2] (scot %ui oldest))
          ==
        ~>  %slog.[0 log-message]
        :_  k
        (missing-parent-effects last-id oldest u.peer-id)
      =/  print-var
        %^  cat  3
          %-  crip
          "heard-elders: Processed elders and found intersection: ".
          "requesting next block at height "
        (rsh [3 2] (scot %ui +(page-number.u.latest-known)))
      ~>  %slog.[0 print-var]
      ::  request next block after our highest known block
      ::  this will trigger either catchup or reorg from this point
      :_  k
      [%request %block %by-height +(page-number.u.latest-known)]~
    ::
    ++  check-duplicate-block
      ~/  %check-duplicate-block
      |=  digest=block-id:t
      ?|  (~(has h-by blocks.c.k) digest)
          (~(has h-by pending-blocks.c.k) digest)
      ==
    ::
    ++  check-genesis
      ~/  %check-genesis
     |=  [pag=page:t btc-hash=(unit btc-hash:t) =genesis-seal:t]
     ^-  ?
     =/  check-digest  (check-digest:page:t pag)
     =/  pow  ~(pow get:page:t pag)
     =/  check-pow-hash=?
      ?.  check-pow-flag:t
        %.y
      =/  pow=(unit pow-artifact:t)  ~(pow get:page:t pag)
      ?~  pow
        %.n
      ?:  (legacy-v4-proof-artifact:con u.pow)
        %.n
      ?:  ?=([%ai-pow *] u.pow)
        %.n
      =/  prf=(unit proof:sp)  ((soft proof:sp) u.pow)
      ?~  prf
        %.n
      %-  check-target:mine
      :_  ~(target get:page:t pag)
      (proof-to-pow:zeke u.prf)
     =/  check-pow-valid=?  (check-pow pag)
     ::
     ::  check if timestamp is in base field, this will anchor subsequent timestamp checks
     ::  since child block timestamps have to be within a certain range of the most recent
     ::  N blocks.
     =/  check-timestamp=?  (based:zeke ~(timestamp get:page:t pag))
     =/  check-txs=?  =(~(tx-ids get:page:t pag) *(z-set tx-id:t))
     =/  check-epoch=?  =(~(epoch-counter get:page:t pag) *@)
     =/  check-target=?  =(~(target get:page:t pag) genesis-target:t)
     =/  check-work=?  =(~(accumulated-work get:page:t pag) (compute-work:page:t genesis-target:t))
     =/  cb=coinbase-split:t  ~(coinbase get:page:t pag)
     =/  check-coinbase=?
       ?-  -.cb
         %0  =(+.cb *(z-map sig:t @))
         %1  %.n
       ==
     =/  check-height=?  =(~(height get:page:t pag) *page-number:t)
     =/  check-btc-hash=?
       ?~  btc-hash
         ~>  %slog.[0 'check-genesis: Not checking btc hash when validating genesis block']
         %.y
       =(~(parent get:page:t pag) (hash:btc-hash:t u.btc-hash))
     ::
     ::  check that the message matches what's in the seal
     =/  check-msg=?
       ?~  genesis-seal
         ~>  %slog.[1 'check-genesis: Genesis seal not set, cannot check genesis block']  !!
       =((hash:page-msg:t ~(msg get:page:t pag)) msg-hash.u.genesis-seal)
     =/  check-checkpoint=?
       %-  checkpoint-digest-valid:con
       [~(height get:page:t pag) ~(digest get:page:t pag) genesis-seal]
     ~&  :*  check-digest+check-digest
             check-pow-hash+check-pow-hash
             check-pow-valid+check-pow-valid
             check-timestamp+check-timestamp
             check-txs+check-txs
             check-epoch+check-epoch
             check-target+check-target
             check-work+check-work
             check-coinbase+check-coinbase
             check-height+check-height
             check-msg+check-msg
             check-btc-hash+check-btc-hash
             check-checkpoint+check-checkpoint
         ==
     ?&  check-digest
         check-pow-hash
         check-pow-valid
         check-timestamp
         check-txs
         check-epoch
         check-target
         check-work
         check-coinbase
         check-height
         check-msg
         check-btc-hash
         check-checkpoint
     ==
    ::  +check-pow dispatches a version-%4 (%ai-pow) block to +ai-pow-verify
    ::  in /common/pow (the mandatory Rust jet). Sample: the rule version from
    ::  this block's height, the transparent artifact `[%ai-pow nonce certificate]`,
    ::  the structured block-commitment noun
    ::  (jammed + BLAKE3'd inside the jet to match the miner), and the target as a
    ::  `merge:bignum` LE atom. Safe: `validate-page-without-txs-da` rejects
    ::  pre-activation `%ai-pow` (via `proof-version-valid-at-height`) before
    ::  `check-pow` runs.
    ++  check-pow
      ~/  %check-pow
      |=  pag=page:t
      (fall (mole |.((verify-page-pow constants.k pag eny))) %.n)
    ::
    ::  Compute per-lock-root canonical output sources and jam bit-weights in O(N)
    ::  using the exact +build-outputs rule (tx-engine-1.hoon), depending only on
    ::  stripped seeds and immutable sources already present in the transaction.
    ++  build-output-sources-v1
      |=  sps=spends:v1:t
      ^-  (z-map hash:t [src=source:t weight=@ud])
      =/  [grouped=(z-map hash:t seeds:v1:t) reused=(z-set hash:t)]
        %+  roll  ~(tap z-by sps)
        |=  $:  [* sp=spend:v1:t]
                acc=[g=(z-map hash:t seeds:v1:t) r=(z-set hash:t)]
            ==
        =/  signed=?
          ?-  -.sp
            %0  ?=(^ signature.+.sp)
            %1  ?=(^ pkh.witness.+.sp)
          ==
        =/  seds=(list seed:v1:t)
          ?-  -.sp
            %0  ~(tap z-in seeds.+.sp)
            %1  ~(tap z-in seeds.+.sp)
          ==
        %+  roll  seds
        |=  [s=seed:v1:t a=_acc]
        =/  s0=seed:v1:t  s(output-source ~)
        =/  prev=seeds:v1:t  (fall (~(get z-by g.a) lock-root.s0) *seeds:v1:t)
        =/  ng=(z-map hash:t seeds:v1:t)
          (~(put z-by g.a) lock-root.s0 (~(put z-in prev) s0))
        =/  nr=(z-set hash:t)  r.a
        =?  nr  &(signed ?=(^ output-source.s))
          (~(put z-in nr) p.u.output-source.s)
        =.  nr
          %+  roll  ~(tap z-by note-data.s)
          |=  [[* v=*] rr=_nr]
          ?:  ?=([[a=@ b=@ c=@ d=@ e=@] f=?] v)
            =/  mh=(unit hash:t)  ((soft hash:t) -.v)
            ?~  mh  rr
            (~(put z-in rr) u.mh)
          ?:  ?=([a=@ b=@ c=@ d=@ e=@] v)
            =/  mh=(unit hash:t)  ((soft hash:t) v)
            ?~  mh  rr
            (~(put z-in rr) u.mh)
          rr
        [ng nr]
      %-  ~(urn z-by grouped)
      |=  [* seds=seeds:v1:t]
      ^-  [src=source:t weight=@ud]
      =/  src=source:t  [(hash:seeds:v1:t seds) %.n]
      =/  weight=@ud
        ?:  (~(has z-in reused) p.src)
          20
        (met 0 (jam [~ src]))
      [src weight]
    ::
    ::  Deterministically canonicalize unhashed output-source fields on a
    ::  signature-free spend's seeds in strict O(N) via an exact bottom-up
    ::  Tree DP over the 8 treap boundary states (root, leftmost, rightmost) in
    ::  {0,1}^3, weighted by actual jam bit-size (with backref awareness).
    ::  Confluent across all 2^N valid same-tx-id variants.
    ++  canonicalize-seeds-v1
      |=  $:  seds=seeds:v1:t
              protected=(z-set seed:v1:t)
              src-map=(z-map hash:t [src=source:t weight=@ud])
          ==
      ^-  seeds:v1:t
      |^
      ?.  %+  lien  ~(tap z-in seds)
          |=  s=seed:v1:t
          ?&  ?=(^ output-source.s)
              !(~(has z-in protected) s(output-source ~))
          ==
        seds
      =/  target=hash:t  (hash:seeds:v1:t seds)
      =/  all-stripped=seeds:v1:t
        %-  ~(gas z-in *seeds:v1:t)
        %+  turn  ~(tap z-in seds)
        |=  s=seed:v1:t
        ?:  |(?=(@ output-source.s) (~(has z-in protected) s(output-source ~)))
          s
        s(output-source ~)
      ?:  =(target (hash:seeds:v1:t all-stripped))
        all-stripped
      =/  raw-tr=(tree seed:v1:t)
        =/  tr=seeds:v1:t  seds
        |-  ^-  (tree seed:v1:t)
        ?@  tr  ~
        [n.tr $(tr l.tr) $(tr r.tr)]
      =/  root-sts=(list dp-st)  (dp raw-tr)
      =/  best=(unit dp-st)  (pick-min root-sts)
      ?~  best  seds
      =/  res=(unit seeds:v1:t)  ((soft seeds:v1:t) tr.u.best)
      ?~  res  seds
      ?:  =(target (hash:seeds:v1:t u.res))
        u.res
      seds
      ::
      +$  dp-cand  [bit=? w=@ud sed=seed:v1:t t=@ d=@]
      +$  dp-st    [cost=@ud tr=(tree seed:v1:t) rt=dp-cand lm=dp-cand rm=dp-cand]
      ++  mk-cand
        |=  [bit=? w=@ud sed=seed:v1:t]
        ^-  dp-cand
        :*  bit
            w
            sed
            (digest-to-atom:tip5:zeke (tip sed))
            (digest-to-atom:tip5:zeke (double-tip sed))
        ==
      ++  gor-c
        |=  [a=dp-cand b=dp-cand]
        ^-  ?
        ?&  !=(sed.a sed.b)
            ?:  =(t.a t.b)
              (dor-tip sed.a sed.b)
            (lth t.a t.b)
        ==
      ++  mor-c
        |=  [a=dp-cand b=dp-cand]
        ^-  ?
        ?&  !=(sed.a sed.b)
            ?:  =(d.a d.b)
              (dor-tip sed.a sed.b)
            (lth d.a d.b)
        ==
      ++  pick-min
        |=  sts=(list dp-st)
        ^-  (unit dp-st)
        %+  roll  sts
        |=  [s=dp-st best=(unit dp-st)]
        ?~  best  `s
        ?:  (lth cost.s cost.u.best)  `s
        best
      ++  pick-left
        |=  [lsts=(list dp-st) c=dp-cand lm-b=?]
        ^-  (unit dp-st)
        %+  roll  lsts
        |=  [sl=dp-st best=(unit dp-st)]
        ?.  ?&(=(bit.lm.sl lm-b) (mor-c c rt.sl) (gor-c rm.sl c))
          best
        ?~  best  `sl
        ?:  (lth cost.sl cost.u.best)  `sl
        best
      ++  pick-right
        |=  [rsts=(list dp-st) c=dp-cand rm-b=?]
        ^-  (unit dp-st)
        %+  roll  rsts
        |=  [sr=dp-st best=(unit dp-st)]
        ?.  ?&(=(bit.rm.sr rm-b) (mor-c c rt.sr) (gor-c c lm.sr))
          best
        ?~  best  `sr
        ?:  (lth cost.sr cost.u.best)  `sr
        best
      ++  combine-node
        |=  $:  cands=(list dp-cand)
                has-l=?
                has-r=?
                lsts=(list dp-st)
                rsts=(list dp-st)
            ==
        ^-  (list dp-st)
        =|  out=(list dp-st)
        |-
        ?~  cands  (flop out)
        =/  c=dp-cand  i.cands
        =/  c-cost=@ud  w.c
        ?.  has-l
          ?.  has-r
            $(cands t.cands, out [[c-cost [sed.c ~ ~] c c c] out])
          =/  br0=(unit dp-st)  (pick-right rsts c %.n)
          =/  br1=(unit dp-st)  (pick-right rsts c %.y)
          =?  out  ?=(^ br0)
            [[(add c-cost cost.u.br0) [sed.c ~ tr.u.br0] c c rm.u.br0] out]
          =?  out  ?=(^ br1)
            [[(add c-cost cost.u.br1) [sed.c ~ tr.u.br1] c c rm.u.br1] out]
          $(cands t.cands)
        ?.  has-r
          =/  bl0=(unit dp-st)  (pick-left lsts c %.n)
          =/  bl1=(unit dp-st)  (pick-left lsts c %.y)
          =?  out  ?=(^ bl0)
            [[(add c-cost cost.u.bl0) [sed.c tr.u.bl0 ~] c lm.u.bl0 c] out]
          =?  out  ?=(^ bl1)
            [[(add c-cost cost.u.bl1) [sed.c tr.u.bl1 ~] c lm.u.bl1 c] out]
          $(cands t.cands)
        =/  bl0=(unit dp-st)  (pick-left lsts c %.n)
        =/  bl1=(unit dp-st)  (pick-left lsts c %.y)
        =/  br0=(unit dp-st)  (pick-right rsts c %.n)
        =/  br1=(unit dp-st)  (pick-right rsts c %.y)
        =?  out  &(?=(^ bl0) ?=(^ br0))
          [[:(add c-cost cost.u.bl0 cost.u.br0) [sed.c tr.u.bl0 tr.u.br0] c lm.u.bl0 rm.u.br0] out]
        =?  out  &(?=(^ bl0) ?=(^ br1))
          [[:(add c-cost cost.u.bl0 cost.u.br1) [sed.c tr.u.bl0 tr.u.br1] c lm.u.bl0 rm.u.br1] out]
        =?  out  &(?=(^ bl1) ?=(^ br0))
          [[:(add c-cost cost.u.bl1 cost.u.br0) [sed.c tr.u.bl1 tr.u.br0] c lm.u.bl1 rm.u.br0] out]
        =?  out  &(?=(^ bl1) ?=(^ br1))
          [[:(add c-cost cost.u.bl1 cost.u.br1) [sed.c tr.u.bl1 tr.u.br1] c lm.u.bl1 rm.u.br1] out]
        $(cands t.cands)
      ++  dp
        |=  tr=(tree seed:v1:t)
        ^-  (list dp-st)
        ?~  tr  ~
        =/  cur=seed:v1:t  n.tr
        =/  has-l=?  ?=(^ l.tr)
        =/  has-r=?  ?=(^ r.tr)
        =/  lsts=(list dp-st)  $(tr l.tr)
        =/  rsts=(list dp-st)  $(tr r.tr)
        =/  s0=seed:v1:t  cur(output-source ~)
        =/  cands=(list dp-cand)
          ?:  (~(has z-in protected) s0)
            ~[(mk-cand ?=(^ output-source.cur) 0 cur)]
          =/  msrc=(unit [src=source:t weight=@ud])
            (~(get z-by src-map) lock-root.cur)
          ?~  msrc
            ~[(mk-cand %.n 0 s0)]
          ~[(mk-cand %.n 0 s0) (mk-cand %.y weight.u.msrc cur(output-source `src.u.msrc))]
        (combine-node cands has-l has-r lsts rsts)
      --
    ::
    ::  Verify without signature verification that a strictly smaller v1 variant
    ::  differs from an already-validated stored tx ONLY in signature-free spend
    ::  seeds (keeping every signed spend, witness, and fee identical).
    ++  is-valid-unsigned-shrink
      |=  [raw=raw-tx:t stored=raw-tx:t]
      ^-  ?
      ?.  &(?=(@ -.raw) ?=(@ -.stored))
        %.n
      ?.  =(~(key z-by spends.raw) ~(key z-by spends.stored))
        %.n
      %+  levy  ~(tap z-by spends.raw)
      |=  [nam=nname:t sp=spend:v1:t]
      ^-  ?
      =/  ssp=spend:v1:t  (~(got z-by spends.stored) nam)
      ?.  =(-.sp -.ssp)  %.n
      ?-  -.sp
          %0
        ?>  ?=(%0 -.ssp)
        ?:  |(?=(^ signature.+.sp) ?=(^ signature.+.ssp))
          =(sp ssp)
        ?&  =(fee.+.sp fee.+.ssp)
            (validate-without-signatures:spend:v1:t sp)
        ==
      ::
          %1
        ?>  ?=(%1 -.ssp)
        ?:  |(?=(^ pkh.witness.+.sp) ?=(^ pkh.witness.+.ssp))
          =(sp ssp)
        ?&  =(witness.+.sp witness.+.ssp)
            =(fee.+.sp fee.+.ssp)
            (validate-without-signatures:spend:v1:t sp)
        ==
      ==
    ::
    ::  Deterministically canonicalize unhashed, un-signed v1 payload fields in
    ::  O(N) (output-source on signature-free spends and stub-LMP axis > 1 on
    ::  fund notes), preserving tx-id, non-increasing size, and output validity.
    ++  canonicalize-raw-tx
      |=  raw=raw-tx:t
      ^-  raw-tx:t
      ?^  -.raw
        raw
      ?.  (has-malleable-noncanonical:con raw)
        raw
      =/  src-map=(z-map hash:t [src=source:t weight=@ud])
        (build-output-sources-v1 spends.raw)
      ::  For multi-spend txs, collect stripped seeds appearing more than once
      ::  across spends in O(N) so pre-126,000 cross-spend dedup pairs keep
      ::  their output-source without shielding unrelated spends.
      =/  protected=(z-set seed:v1:t)
        ?.  (gth ~(wyt z-by spends.raw) 1)
          *(z-set seed:v1:t)
        =<  protected
        %+  roll  ~(tap z-by spends.raw)
        |=  $:  [* sp=spend:v1:t]
                acc=[seen=(z-set seed:v1:t) protected=(z-set seed:v1:t)]
            ==
        =/  seds=(list seed:v1:t)
          ?-  -.sp
            %0  ~(tap z-in seeds.+.sp)
            %1  ~(tap z-in seeds.+.sp)
          ==
        %+  roll  seds
        |=  [s=seed:v1:t a=_acc]
        =/  s0=seed:v1:t  s(output-source ~)
        ?:  (~(has z-in seen.a) s0)
          [seen.a (~(put z-in protected.a) s0)]
        [(~(put z-in seen.a) s0) protected.a]
      =/  canon-spends=spends:v1:t
        %-  ~(urn z-by spends.raw)
        |=  [nam=nname:t sp=spend:v1:t]
        ^-  spend:v1:t
        ?-  -.sp
            %0
          ?^  signature.+.sp  sp
          =/  new-seeds=seeds:v1:t
            (canonicalize-seeds-v1 seeds.+.sp protected src-map)
          ?:  =(new-seeds seeds.+.sp)  sp
          [%0 signature.+.sp new-seeds fee.+.sp]
        ::
            %1
          =/  sen=spend-1:v1:t  +.sp
          =.  seeds.sen
            ?^  pkh.witness.sen  seeds.sen
            (canonicalize-seeds-v1 seeds.sen protected src-map)
          =.  lmp.witness.sen
            =/  proof=lock-merkle-proof:t  lmp.witness.sen
            ?@  -.proof  proof
            ?.  =(-.nam fund-note-firstname:t)
              proof
            ?.  (gth axis.proof 1)  proof
            proof(axis 1)
          [%1 sen]
        ==
      ?:  =(canon-spends spends.raw)
        raw
      =/  cand=raw-tx:t  raw(spends canon-spends)
      ?.  =(~(id get:raw-tx:t raw) (compute-id:raw-tx:t cand))
        raw
      ?.  (lte ~(size get:raw-tx:t cand) ~(size get:raw-tx:t raw))
        raw
      =/  built=tx:t  (new:tx:t cand 0)
      ?.  (validate:outputs:t ~(outputs get:tx:t built))
        raw
      cand
    ::
    ++  heard-tx
      ~/  %heard-tx
      |=  [wir=wire now=@da raw=raw-tx:t eny=@]
      ^-  [(list effect:dk) kernel-state:dk]
      ~>  %slog.[0 'heard-tx: Received raw transaction']
      ::
      ::  check if the raw-tx contents are in base field
      ?.  (based:raw-tx:t raw)
        :_  k
        (liar-effect wir %raw-tx-not-based)
      ::
      ::  Mempool admission includes the empty-page overhead in the transaction
      ::  size and rejects transactions that cannot fit within max-block-size.
      =/  tx-size=@  ~(size get:raw-tx:t raw)
      ?:  %+  gth
            (add tx-size (compute-size-without-txs:page:t *page:t))
          max-block-size:t
        ~>  %slog.[1 'heard-tx: Transaction too large to fit in a block, discarding']
        `k
      ::
      ::  check tx-id. this is faster than calling validate:raw-tx (which also checks the id)
      ::  so we do it first
      =/  computed-res=(unit hash:t)
        (mole |.((compute-id:raw-tx:t raw)))
      ?~  computed-res
        :_  k
        (liar-effect wir %tx-id-invalid)
      =/  computed-id=hash:t  u.computed-res
      =/  claimed-id=hash:t  ~(id get:raw-tx:t raw)
      ?.  =(computed-id claimed-id)
        =/  log-message
          ;:  (cury cat 3)
            'heard-tx: Invalid transaction id: '
            (to-b58:hash:t claimed-id)
            ', expected: '
            (to-b58:hash:t computed-id)
          ==
        ~>  %slog.[1 log-message]
        :_  k
        (liar-effect wir %tx-id-invalid)
      ?.  (valid-stub-axes:raw-tx:t raw)
        `k
      =/  has-heaviest=?  !=(~ heaviest-block.c.k)
      ?.  has-heaviest
        ~>  %slog.[1 'heard-tx: No heaviest block yet, discarding transaction']
        `k
      ::
      =/  id-b58  (to-b58:hash:t computed-id)
      =/  cur-height=page-number:t
        get-cur-height:con
      =/  cand-height=page-number:t
        +(cur-height)
      ::  check if we already have raw-tx before expensive spend verification
      ?:  (has-raw-tx:con computed-id)
        =/  stored=raw-tx:t  (got-raw-tx:con computed-id)
        ?.  =(raw stored)
          ::  Only allow the deterministic canonical form of a non-canonical
          ::  malleable stored tx (not yet in any accepted block) to replace it
          ::  when strictly smaller. Canonical stored txs (including all signed
          ::  spends and bridge txs) short-circuit in O(N) without jamming
          ::  stored or verifying signatures.
          ?.  ?&  (has-malleable-noncanonical:con stored)
                  !(in-accepted-block:con computed-id)
              ==
            ~>  %slog.[1 'heard-tx: Ignoring variant payload for known tx-id']
            `k
          ?:  (gte tx-size ~(size get:raw-tx:t stored))
            ~>  %slog.[1 'heard-tx: Ignoring non-shrinking variant payload for known tx-id']
            `k
          =/  cand-res=(unit raw-tx:t)  (mole |.((canonicalize-raw-tx stored)))
          ?~  cand-res
            ~>  %slog.[1 'heard-tx: Ignoring variant payload after canonicalization failure']
            `k
          ?:  =(raw u.cand-res)
            =.  c.k  (replace-raw-tx:con raw)
            ~>  %slog.[1 'heard-tx: Replaced stored non-canonical tx with smaller valid canonical variant']
            `k
          ::  Fallback for exotic jam-backref variants: monotonically shrink
          ::  pending/legacy non-canonical stored txs when all signed spends,
          ::  witnesses, and fees match identically (zero Schnorr verification)
          ::  and outputs remain consensus-valid.
          =/  shrink-ok=(unit ?)
            %-  mole
            |.
            ?&  (is-valid-unsigned-shrink raw stored)
                (validate:outputs:t ~(outputs get:tx:t (new:tx:t raw cand-height)))
            ==
          ?.  =(`%.y shrink-ok)
            ~>  %slog.[1 'heard-tx: Ignoring non-matching variant payload for known tx-id']
            `k
          =/  next-res=(unit raw-tx:t)  (mole |.((canonicalize-raw-tx raw)))
          =/  next=raw-tx:t  (fall next-res raw)
          ?:  (gte ~(size get:raw-tx:t next) ~(size get:raw-tx:t stored))
            ~>  %slog.[1 'heard-tx: Ignoring non-shrinking fallback variant for known tx-id']
            `k
          =.  c.k  (replace-raw-tx:con next)
          ~>  %slog.[1 'heard-tx: Replaced stored non-canonical tx with smaller valid unsigned variant']
          `k
        ::  Duplicate txs are never re-added to the mempool. Peer-origin
        ::  duplicates emit only %seen; echoing them would create gossip loops.
        ::  Local grpc duplicates are operator re-submissions and are gossiped
        ::  immediately using the already-validated stored raw-tx. New-heaviest
        ::  events also announce retained txs, but wallet resends should not
        ::  wait for block progress.
        =/  re-gossip=?  (local-tx-submission wir)
        =/  log-message
          %^  cat  3
            ?:  re-gossip
              'heard-tx: Transaction id already seen, re-broadcasting: '
            'heard-tx: Transaction id already seen: '
          id-b58
        ~>  %slog.[1 log-message]
        =/  seen=(list effect:dk)
          [%seen %tx computed-id]~
        :_  k
        ?.  re-gossip  seen
        [[%gossip [%local %local-resend ~] %0 %heard-tx stored] seen]
      ::
      ::  A transaction explicitly requested by a pending block must bypass
      ::  heaviest-tip pre-filters (including v0 cutover and next-height fee
      ::  gating) so competing or boundary-height pending blocks cannot
      ::  deadlock waiting on a valid missing transaction.
      =/  is-needed=?  (needed-by-block:con computed-id)
      ::  v0 transactions are unmineable when the next candidate height is
      ::  at/after the v1 cutover (tx-acc rejects them with
      ::  %v0-tx-after-cutoff). Discard them on receipt so they cannot lock
      ::  inputs or be re-gossipped forever.
      =/  v0-valid=?
        ?:  is-needed  %.y
        ?^  -.raw
          (lth cand-height v1-phase.constants.k)
        %.y
      ?.  v0-valid
        ~>  %slog.[1 'heard-tx: v0 transaction cannot be mined at next height, discarding']
        `k
      ::
      ::  cheap read-only balance/spent/canonical pre-filters before
      ::  fee-word counting and spend validation
      ?.  ?:(is-needed %.y (inputs-in-heaviest-balance:con raw))
        ::  input(s) in tx not in balance, discard tx
        ~>  %slog.[1 'heard-tx: Inputs not in heaviest balance, discarding transaction']
        `k
      ?:  ?:(is-needed %.n (inputs-spent:con raw))
        ::  inputs present in spent-by, discard tx
        ~>  %slog.[1 'heard-tx: Inputs present in spent-by, discarding transaction']
        `k
      ::  Reject non-canonical malleable payloads (un-signed output-source or
      ::  fund-note stub axis != 1) from mempool admission so honest miners and
      ::  P2P caches only carry canonical bodies; pending blocks (is-needed=%.y)
      ::  still accept and O(N)-canonicalize all consensus-valid transactions.
      ?:  ?:(is-needed %.n (has-malleable-noncanonical:con raw))
        ~>  %slog.[1 'heard-tx: Rejecting non-canonical malleable transaction from mempool']
        `k
      ::
      ::  reject v1 transactions that cannot pass the same minimum-fee gate
      ::  used at block inclusion (checked at cand-height, the next block).
      ::  Guarded with mole so merged note-data leaf-limit exits emit liar-peer
      ::  rather than crashing ++poke.
      =/  fee-res=(unit ?)
        ?:  is-needed  `%.y
        ?^  -.raw
          `%.y
        (mole |.((meets-min-fee:spends:t [spends.raw cand-height])))
      ?~  fee-res
        :_  k
        (liar-effect wir %tx-invalid)
      ?.  u.fee-res
        ~>  %slog.[1 'heard-tx: Transaction fee below minimum, discarding']
        `k
      ::
      =/  body-res=(unit ?)
        %-  mole
        |.
        ?^  -.raw
          (validate:raw-tx:t raw)
        ::  Basedness, ID, and cheap admission pre-filters were checked above;
        ::  validate the v1 spends once.
        (validate:spends:v1:t spends.raw)
      ?~  body-res
        :_  k
        (liar-effect wir %tx-invalid)
      ?.  u.body-res
        ~>  %slog.[1 'heard-tx: Transaction invalid, discarding']
        `k
      ::  Merged output sources depend only on the body's seeds, not the
      ::  input balance, activation height, or output origin-page.
      =/  outputs-res=(unit ?)
        %-  mole
        |.
        ?^  -.raw
          %.y
        =/  built=tx:t  (new:tx:t raw cand-height)
        (validate:outputs:t ~(outputs get:tx:t built))
      ?~  outputs-res
        :_  k
        (liar-effect wir %tx-invalid)
      ?.  u.outputs-res
        ~>  %slog.[1 'heard-tx: Transaction outputs invalid, discarding']
        `k
      ::  Canonicalize unhashed, un-signed v1 fields only after validating the
      ::  original body and outputs (and only on is-needed=%.y, since mempool
      ::  admission already rejects non-canonical malleable bodies).
      ?:  is-needed
        =/  canon-res=(unit raw-tx:t)  (mole |.((canonicalize-raw-tx raw)))
        ?~  canon-res
          :_  k
          (liar-effect wir %tx-invalid)
        =.  raw  u.canon-res
        ::  pending blocks are waiting on tx
        ::  Body-local validation precedes all shared-ID state changes.
        =^  work  c.k  (add-raw-tx:con raw)
        ~>  %slog.[0 'heard-tx: Processing ready blocks']
        (process-ready-blocks now eny work raw)
      ::  no pending blocks waiting on tx; inputs already verified in balance and unspent
      ::  for v1 transactions, validate against current context so
      ::  timelocks and lock requirements are enforced at receipt
      =/  ctx-res=(unit (reason:t ~))
        %-  mole
        |.
        ?^  -.raw
          [%.y ~]
        %-  validate-with-context:spends:t
        :*  get-cur-balance:con
            spends.raw
            cand-height
            max-size.data.constants.k
            bythos-phase.constants.k
        ==
      ?~  ctx-res
        :_  k
        (liar-effect wir %tx-invalid)
      ?.  ?=(%.y -.u.ctx-res)
        ~>  %slog.[1 (cat 3 'heard-tx: Transaction context invalid: ' +.u.ctx-res)]
        `k
      ::
      =^  work  c.k
        (add-raw-tx:con raw)
      :: no blocks were depending on this so work should be empty
      ?>  =(~ work)
      ::
      ~>  %slog.[0 'heard-tx: Heard new valid transaction']
      :-  ~[[%seen %tx ~(id get:raw-tx:t raw)] [%gossip (gossip-context-for wir %initial-acceptance) %0 %heard-tx raw]]
      k
    ::
    ::  +process-ready-blocks: process blocks no longer waitings on txs
    ++  process-ready-blocks
      ~/  %process-ready-blocks
      |=  [now=@da eny=@ work=(list block-id:t) =raw-tx:t]
      ^-  [(list effect:dk) kernel-state:dk]
      ::  .work contains block-ids for blocks that no longer have any
      ::  missing transactions
      =^  eff  k
        %+  roll  work
        |=  [bid=block-id:t effs=(list effect:dk) k=_k]
        =.  ^k  k
        =/  pending=(unit [=page:t heard-at=@])
          (~(get h-by pending-blocks.c.k) bid)
        ?~  pending
          [effs k]
        =/  pag=page:t  page.u.pending
        ::  Validate pending promotion under the current consensus rules.
        ?.  (check-pow pag)
          =.  c.k  (reject-pending-block:con bid)
          :_  k
          [[%seen %block bid ~] [[%liar-block-id bid %failed-pow-check] effs]]
        ::  process the block, skipping the steps that we know its already
        ::  done by the fact that it was in pending-blocks.c.k
        =^  new-effs  k
          %:  process-block-with-txs
            now  eny
            pag
            :: if the block is bad, then tell the driver we dont want to see it
            ::  again
            ~[[%seen %block bid ~]]
          ==
        ::  remove the block from pending blocks. at this point, its either
        ::  been discarded by the kernel or lives in the consensus state
        [(weld new-effs effs) k]
      ::
      eff^k
    ::
    ::
    ::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::::
    ::  the remaining arms are used by both %heard-tx and %heard-block
    ::
    ::  +process-block-with-txs: process a block that we have all txs for
    ::
    ::    this is called along the codepath for both %heard-block and +heard-tx,
    ::    since once we hear the last transaction we're waiting for in a given
    ::    block, we immediately try to validate it. the genesis block does _not_
    ::    go through here.
    ::
    ::    bad-block-effs are effects which are passed through and emitted
    ::    only if the block is bad. If the block is good then ++accept-block
    ::    emits effects and bad-block-effs is ignored.
    ++  process-block-with-txs
      ~/  %process-block-with-txs
      |=  [now=@da eny=@ pag=page:t bad-block-effs=(list effect:dk)]
      ^-  [(list effect:dk) kernel-state:dk]
      =/  digest-b58  (to-b58:hash:t ~(digest get:page:t pag))
      ::
      ::  if we do have all raw-txs, check if pag validates
      ::  (i.e. transactions are valid and size isnt too big)
      =/  new-transfers=(reason:dk tx-acc:t)
        (validate-page-with-txs:con pag)
      ?-    -.new-transfers
          %.y
        (accept-block now eny pag +.new-transfers)
        ::
          %.n
        =/  log-message
          %^  cat  3
            'process-block-with-txs: Block did not validate. Reason: '
          p.new-transfers
        ~>  %slog.[0 log-message]
        ::  did not validate, so we throw the block out and stop
        ::  tracking it
        =.  c.k  (reject-pending-block:con ~(digest get:page:t pag))
        [bad-block-effs k]
      ==
    ::
    ::  +accept-block: update kernel state with new valid block.
    ++  accept-block
      ~/  %accept-block
      |=  [now=@da eny=@ pag=page:t acc=tx-acc:t]
      ^-  [(list effect:dk) kernel-state:dk]
      ::
      ::  page is validated, update consensus and derived state
      =.  c.k  (accept-page:con pag acc now)
      =/  print-var
        =/  pow-print=@t
          =/  pow  ~(pow get:page:t pag)
          ?>  ?=(^ pow)
          ?:  ?=([%ai-pow *] u.pow)
            ' with ai-pow certificate'
          =/  prf=(unit proof:sp)  ((soft proof:sp) u.pow)
          ?~  prf
            ' with malformed proof'
          %+  rap  3
          :~  ' with proof version '  (rsh [3 2] (scot %ui version.u.prf))
          ==
        %-  trip
        ^-  @t
        %+  rap  3
        :~  'accept-block: '
            'block '  (to-b58:hash:t ~(digest get:page:t pag))
            ' added to validated blocks at '  (rsh [3 2] (scot %ui ~(height get:page:t pag)))
            pow-print
        ==
      ~>  %slog.[0 %leaf^print-var]
      =/  effs=(list effect:dk)
        ::  request block N+1 on each peer's heaviest chain
        :+  [%request %block %by-height +(~(height get:page:t pag))]
          ::  tell driver we've seen this block so don't process it again
          [%seen %block ~(digest get:page:t pag) `~(height get:page:t pag)]
        ~
      =/  ai-acceptance=(unit effect:dk)
        =/  pow  ~(pow get:page:t pag)
        ?.  ?=(^ pow)  ~
        ?.  ?=([%ai-pow *] u.pow)  ~
        =/  commit  (block-commitment:page:t pag)
        :-  ~
        :+  %span  %ai-pow-accepted
        :~  'block_height'^n+~(height get:page:t pag)
            'block_id'^s+(to-b58:hash:t ~(digest get:page:t pag))
            'candidate_commitment'^s+(scot %ux (digest-to-atom:tip5:zeke commit))
        ==
      =?  effs  ?=(^ ai-acceptance)
        [u.ai-acceptance effs]
      ::
      =/  old-heavy  heaviest-block.c.k
      =.  c.k  (update-heaviest:con pag)
      ::
      =/  is-new-heaviest=?  !=(old-heavy heaviest-block.c.k)
      ::  if block is the new heaviest block, gossip it to peers
      =?  effs  is-new-heaviest
        ~>  %slog.[0 'accept-block: New heaviest block!']
        =/  span=span-effect:dk
          :+  %span  %new-heaviest-chain
          :~  'block_height'^n+~(height get:page:t pag)
              'heaviest_block_digest'^s+(to-b58:hash:t ~(digest get:page:t pag))
              'block_target'^s+(scot %ux (merge:bignum:t ~(target get:page:t pag)))
          ==
        :*  [%gossip [%chain %new-head ~] %0 %heard-block pag]
            span
            effs
        ==
      ::  case (a): block validated but not new heaviest - it's on a side chain
      =?  effs  !is-new-heaviest
          :_  effs
          :+  %span  %orphaned-block
          :~  'block_id'^s+(to-b58:hash:t ~(digest get:page:t pag))
              'block_height'^n+~(height get:page:t pag)
              'event_type'^s+'side-chain-orphan'
          ==
      ::
      =/  is-reorg=?
        ?~  old-heavy  %.n  ::  first block after genesis, not a reorg
        &(is-new-heaviest !=(~(parent get:page:t pag) u.old-heavy))
      ::  case (b): new heaviest block - check if it's a reorganization
      =?  effs  is-reorg
        ?~  old-heavy  effs
        ::  reorganization detected - previous heaviest block is now orphaned
        =/  orphaned-block-span=span-effect:dk
          :+  %span  %orphaned-block
          :~  'block_id'^s+(to-b58:hash:t u.old-heavy)
              'new_heaviest_block'^s+(to-b58:hash:t ~(digest get:page:t pag))
              'new_height'^n+~(height get:page:t pag)
              'event_type'^s+'reorg-orphan'
          ==
        =/  reorg-span=span-effect:dk
          :+  %span  %chain-reorg
          :~  'block_id'^s+(to-b58:hash:t u.old-heavy)
              'new_heaviest_height'^n+~(height get:page:t pag)
              'event_type'^s+'reorg'
          ==
        [orphaned-block-span reorg-span effs]
      ::
      ::  Update derived state BEFORE garbage collection, which needs the
      ::  canonical page-number -> block-id index (heaviest-chain.d.k) to tell
      ::  an orphaned block from one on the heaviest chain. On a reorg this
      ::  index only names the winning chain once +update has run, so
      ::  collecting first would classify blocks against the chain we just
      ::  left. +update walks the heaviest chain's parents, which garbage
      ::  collection never drops, and nothing between here and the old call
      ::  site reads d.k -- so it is safe to hoist.
      =.  d.k  (update:der c.k pag)
      ::
      ::  On reorg, release the abandoned branch's transaction claims against
      ::  the updated canonical index. Unclaimed retained transactions return
      ::  to the mempool; accepted block records remain available for a reorg back.
      =?  c.k  is-reorg
        ?~  old-heavy  c.k
        =.  c.k  (release-orphaned-branch:con u.old-heavy heaviest-chain.d.k)
        (reclaim-canonical-branch:con u.old-heavy)
      ::
      ::  Garbage collect pending blocks and excluded transactions.
      ::  Garbage collection only runs when we receive a new heaviest
      ::  block, since that's when the block height advances and we can
      ::  determine what's expired. Pending blocks are removed based on
      ::  elapsed heaviest blocks since they were heard. Excluded txs are
      ::  removed based on the same criteria with the added check that they
      ::  they aren't spent in the current heaviest chain -- which is also what
      ::  drops a tx just handed back by +release-orphaned-branch above, if the
      ::  winning chain spent its inputs via some other tx.
      =?  c.k  is-new-heaviest
        (garbage-collect:con retain.a.k)
      ::
      ::  Historical heads can advance many times per second during catch-up.
      ::  Only repeat mempool announcements within the driver's one-day relay
      ::  window. Initial acceptance and explicit resends are independent.
      =/  near-head=?
        (lte (time-in-secs:page:t now) (add ~(timestamp get:page:t pag) 86.400))
      =?  effs  &(is-new-heaviest near-head)
        (weld regossip-excluded-txs-effects effs)
      ::  regossip block transactions if mining
      =.  effs  (weld (regossip-block-txs-effects pag) effs)
      ::
      ::  tell the miner about the new block
      =.  m.k  (heard-new-block:min c.k now)
      ::
      ?.  =(old-heavy heaviest-block.c.k)
        =^  mining-effs  k  do-mine
        =.  effs  (weld mining-effs effs)
        effs^k
      ::
      effs^k
    ::
    ::  +liar-effect: produce the appropriate liar effect
    ::
    ::    this only produces the `%liar-peer` effect. the other possibilities
    ::    are receiving a bad block or tx via the grpc driver or from within
    ::    the miner module or +do-genesis. in this case we just emit a
    ::    warning and crash, since that means there's a bug.
    ++  liar-effect
      ~/  %liar-effect
      |=  [wir=wire r=term]
      ^-  (list effect:dk)
      ?+    wir  ~|("liar-effect: Bad wire for liar effect! {<wir>}" !!)
          [%poke %libp2p ver=@ typ=?(%gossip %response) %peer-id id=@ *]
        [%liar-peer (need (get-peer-id wir)) r]~
      ::
          [%poke %grpc ver=@ %public *]
        ~>  %slog.[1 (cat 3 'liar-effect: Ignoring invalid public grpc poke: ' r)]
        ~
      ::
          [%poke %grpc ver=@ *]
        ~|  'liar-effect: ATTN: received a bad block or tx via grpc driver'
        !!
      ::
          [%poke ?(%zk-pow-miner %ai-pow-miner) *]
        ::  this indicates that one of the miner modules built a bad block
        ::  and then told the kernel about it. alternatively, +do-genesis
        ::  produced a bad genesis block. this should never happen — it
        ::  indicates a serious bug otherwise. The wire's second
        ::  component identifies which miner produced the bad block.
        ~|  'liar-effect: ATTN: miner or +do-genesis produced a bad block!'
        !!
      ::
          [%poke %sys *]
        ?:  =(%not-a-genesis-block r)
          ~|  'liar-effect: ATTN: received a bad genesis block! check pow params and jamfile'
          !!
        ~|  'liar-effect: ATTN: received an unknown bad poke!'
        !!
      ==
    ::
    ::  Context belongs to this effect, not to the retained transaction.
    ++  gossip-context-for
      |=  [wir=wire phase=gossip-phase:dk]
      ^-  gossip-context:dk
      =/  source=(unit peer-id:dk)  (get-peer-id wir)
      ?~  source
        ?:  (local-tx-submission wir)
          [%local phase ~]
        [%kernel phase ~]
      [%peer phase source]
    ::
    ++  get-peer-id
      ~/  %get-peer-id
      |=  wir=wire
      ^-  (unit @)
      =/  =(pole)  wir
      ?.  ?=([%poke %libp2p ver=@ typ=?(%gossip %response) %peer-id id=@ *] pole)
        ~
      (some id.pole)
    ::
    ::  +local-tx-submission: did this poke come from the local grpc driver?
    ::
    ::    true only for the %grpc wire, which the grpc driver stamps on pokes
    ::    it makes on behalf of a local client (e.g. `nockchain-wallet
    ::    send-tx`). a tx gossiped to us by a peer arrives on a %libp2p wire
    ::    and is never a local submission. used by +heard-tx to decide whether
    ::    re-hearing a tx we already hold should re-announce it; answering
    ::    %.y for a peer-sourced wire would create an infinite gossip loop.
    ++  local-tx-submission
      ~/  %local-tx-submission
      |=  wir=wire
      ^-  ?
      =/  =(pole)  wir
      ?:  ?=([%poke %grpc ver=@ %public *] pole)
        %.n
      ?=([%poke %grpc ver=@ *] pole)
    ::
    ++  handle-command
      ~/  %handle-command
      |=  [now=@da eny=@ =command:dk]
      ^-  [(list effect:dk) kernel-state:dk]
      ~>  %slog.[0 (cat 3 'handle-command: ' -.command)]
      ::  ~&  "handling command: {<-.command>}"
      ?:  &(?=(init-only-command:dk -.command) !init.a.k)
        ::  kernel no longer in init phase, can't do init-only command
        ~>  %slog.[1 'handle-command: Kernel no longer in init phase, cannot do init-only command']
        `k
      ?:  &(?!(?=(init-command:dk -.command)) init.a.k)
        ::  kernel in init phase, can't perform non-init command
        ~>  %slog.[1 'handle-command: Kernel is in init phase, cannot do non-init command']
        `k
      |^
      ?-  -.command
          %born
        ::  We leave this string interpolation in because %born only happens once on boot
        ~&  constants+constants.k
        (do-born eny)
      ::
          %pow
        do-pow
      ::
          %set-mining-key
        do-set-mining-key
      ::
          %set-mining-key-advanced
        do-set-mining-key-advanced
      ::
          %enable-mining
        do-enable-mining
      ::
          %timer
        do-timer
      ::
          %set-genesis-seal
        =.  c.k  (set-genesis-seal:con p.command)
        `k
      ::
          %genesis
        do-genesis
      ::
          %btc-data
        do-btc-data
      ::
      ::  !!! COMMANDS BELOW ARE ONLY FOR TESTING. NEVER CALL IF RUNNING MAINNET !!!
      ::
          %set-constants
        `k(constants p.command)
      ==
      ::
      ++  do-born
        |=  eny=@
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%born *] command)
        ::  once born command is registered, the init phase is over
        ::  note state update won't be registered unless poke is successful.
        =.  k  k(init.a %.n)
        :: do we have any blocks?
        ?~  heaviest-block.c.k
          ::  no, request genesis block
          ?~  btc-data.c.k
            ~>  %slog.[1 'do-born: No genesis parent btc block hash set, crashing']
            !!
          ::  requesting any genesis block, keeping first one we see.
          ::  we do not request blocks by id so we can only request height 0
          ::  blocks and throw out ones we aren't expecting
          ~>  %slog.[0 'do-born: Requesting genesis block']
          :_  k
          [%request %block %by-height *page-number:t]~
        ::  Seed the driver's accepted frontier before requesting its next height.
        =/  height=page-number:t
          ~(height get:local-page:t (~(got h-by blocks.c.k) u.heaviest-block.c.k))
        =/  born-effects=(list effect:dk)
          :~  [%seen %block u.heaviest-block.c.k `height]
              [%request %block %by-height +(height)]
          ==
        =/  k=kernel-state:dk  k
        =^  mine-effects=(list effect:dk)  k
          do-mine
        ~>  %slog.[0 'do-born: Dumbnet born']
        :_  k
        (weld mine-effects born-effects)
      ::
      ++  do-pow
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%pow *] command)
        ::  Dispatch on the inner pow-variant tag.
        ?-    -.pv.command
        %dumb-zkpow
          =/  commit=block-commitment:t
            (block-commitment:page:t candidate-block.m.k)
          ?.  =(bc.pv.command commit)
            ~>  %slog.[1 'do-pow: Mined for wrong (old) block commitment']
            [~ k]
          ?:  %+  check-target:mine  dig.pv.command
              ~(target get:page:t candidate-block.m.k)
            =/  zk-mining=mining-state:dk  (set-pow:min prf.pv.command)
            =/  zk-miner  ~(. dumb-miner zk-mining d.k constants.k)
            =.  zk-mining  set-digest:zk-miner
            ::  Synthesize a `/poke/zk-pow-miner` wire — the block was
            ::  produced by the zk-pow-miner puzzle path.
            =^  heard-block-effs  k  (heard-block /poke/zk-pow-miner now candidate-block.zk-mining eny)
            :_  k
            heard-block-effs
          [~ k]
        ::
            %ai-pow
          ::  Activation gate: AI puzzle is invalid for any block whose
          ::  height is below ai-pow-activation-height. Reject silently
          ::  (no liar-effect — this is a misconfigured miner, not a
          ::  bad-faith block proposer).
          =/  candidate-height  ~(height get:page:t candidate-block.m.k)
          ?:  (lth candidate-height ai-pow-activation-height.constants.k)
            ~>  %slog.[0 'do-pow: %ai-pow pre-activation; rejected']
            [~ k]
          ::  An unverified artifact cannot change the shared ZK candidate. Build the
          ::  deterministic AI-targeted variant locally, validate it, then submit it
          ::  without mutating the shared candidate-block.
          =/  ai-candidate=page:t
            (build-ai-candidate:con candidate-block.m.k shares.m.k)
          =/  ai-mining=mining-state:dk
            m.k(candidate-block ai-candidate)
          =/  ai-miner  ~(. dumb-miner ai-mining d.k constants.k)
          =.  ai-mining  (set-pow:ai-miner pv.command)
          =/  ai-candidate=page:t  candidate-block.ai-mining
          ?.  (check-pow ai-candidate)
            ~>  %slog.[1 'do-pow: %ai-pow certificate failed verification; rejected']
            [~ k]
          =/  ai-miner-with-pow  ~(. dumb-miner ai-mining d.k constants.k)
          =.  ai-mining  set-digest:ai-miner-with-pow
          ::  Synthesize a `/poke/ai-pow-miner` wire — the block was produced by the
          ::  ai-pow-miner puzzle path.
          =^  heard-block-effs  k  (heard-block /poke/ai-pow-miner now candidate-block.ai-mining eny)
          :_  k
          heard-block-effs
        ==
      ::
      ++  do-set-mining-key
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%set-mining-key *] command)
        =/  pk=(unit schnorr-pubkey:t)
          (mole |.((from-b58:schnorr-pubkey:t v0.command)))
        =/  pkh=(unit hash:t)
          (mole |.((from-b58:hash:t v1.command)))
        ?~  pk
          ~>  %slog.[1 'do-set-mining-key: Invalid mining pubkey, rejected']
          !!
        ?~  pkh
          ~>  %slog.[1 'do-set-mining-key: Invalid mining pubkey, rejected']
          !!
        =/  =sig:t  (new:sig:t u.pk)
        =.  m.k  (set-v0-shares:min [sig 100]~)
        =.  m.k  (set-shares:min [u.pkh 100]~)
        `k
      ::
      ++  do-set-mining-key-advanced
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%set-mining-key-advanced *] command)
        ?:  (gth (lent v0.command) 2)
          ~>  %slog.[1 'do-set-mining-key-advanced: Coinbase split for more than two sigs not yet supported, rejected']
          !!
        ?:  (gth (lent v1.command) 2)
          ~>  %slog.[1 'do-set-mining-key-advanced: Coinbase split for more than two public-key hashes not yet supported, rejected']
          !!
        ::  Mining needs a recipient in either reward era; empty share maps are invalid.
        ?:  ?&(?=(~ v0.command) ?=(~ v1.command))
          ~>  %slog.[1 'do-set-mining-key-advanced: No keys provided, rejected.']
          !!
        ::
        =/  [v0-shares=(list [sig:t @]) crash=?]
          %+  roll  `(list [@ @ (list @t)])`v0.command
          |=  $:  [s=@ m=@ ks=(list @t)]
                  shares=(list [sig:t @])
                  crash=_`?`%|
              ==
          =+  r=(mule |.((from-b58:sig:t m ks)))
          ?:  ?=(%| -.r)
            ((slog p.r) [~ %&])
          [[[p.r s] shares] crash]
        ?:  crash
          ~>  %slog.[1 'do-set-mining-key-advanced: Invalid public keys provided, rejected']
          !!
        =/  [shares=(list [hash:t @]) crash=?]
          %+  roll  `(list [@ @t])`v1.command
          |=  $:  [s=@ h=@t]
                  shares=(list [hash:t @])
                  crash=_`?`%|
              ==
          =+  r=(mule |.(=-(?:((based:hash:t -) - !!) (from-b58:hash:t h))))
          ?:  ?=(%| -.r)
            ((slog p.r) [~ %&])
          [[[p.r s] shares] crash]
        ?:  crash
          ~>  %slog.[1 'do-set-mining-key-advanced: Invalid public keys provided, rejected']
          !!
        =?  m.k  ?=(^ v0-shares)  (set-v0-shares:min v0-shares)
        =?  m.k  ?=(^ shares)     (set-shares:min shares)
        `k
      ::
      ++  do-enable-mining
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%enable-mining *] command)
        ?.  p.command
          ::~&  >  'generation of candidate blocks disabled'
          =.  m.k  (set-mining:min p.command)
          `k
        ?:  no-keys-set:min
          ::  ~&  >
          ::      """
          ::      generation of candidate blocks has not been enabled because mining pubkey
          ::      is empty. set it with %set-mining-key then run %enable-mining again
          ::      """
          `k
        ?:  =(~ heaviest-block.c.k)
          ::~&  >
          ::    """
          ::    generation of candidate blocks enabled. candidate block will be generated
          ::    once a genesis block has been received.
          ::    """
          =.  m.k  (set-mining:min p.command)
          `k
        ::~&  >  'generation of candidate blocks enabled.'
        =.  m.k  (set-mining:min p.command)
        =.  m.k  (heard-new-block:min c.k now)
        ::  Enabling an external miner emits its first candidate without waiting
        ::  for the periodic candidate refresh.
        do-mine
      ::
      ++  do-timer
        ::TODO post-dumbnet: only rerequest transactions a max of once/twice (maybe an admin param)
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%timer *] command)
        ?:  init.a.k
          ::  kernel in init phase, command ignored
          `k
        =/  effects=(list effect:dk)
          %+  turn  missing-tx-ids:con
          |=  =tx-id:t
          ^-  effect:dk
          [%request %raw-tx %by-id tx-id]
        ::
        ::  we always request the next heaviest block with each %timer event
        =/  heavy-height=page-number:t
          ?~  heaviest-block.c.k
            *page-number:t  ::  rerequest genesis block
          +(~(height get:local-page:t (~(got h-by blocks.c.k) u.heaviest-block.c.k)))
        =.  effects
          [[%request %block %by-height heavy-height] effects]
        =.  effects
          (weld regossip-candidate-block-txs-effects effects)
        effects^k
      ::
      ++  do-genesis
        ::  generate genesis block and sets it as candidate block
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%genesis *] command)
        ::  creating genesis block with template
        ~>  %slog.[0 'do-genesis: Creating genesis block with template']
        =/  =genesis-template:t
          (new:genesis-template:t p.command)
        =/  genesis-page=page:t
          (new-genesis:page:t genesis-template now)
        =.  candidate-block.m.k  genesis-page
        =.  c.k  (add-btc-data:con `btc-hash.p.command)
        `k
      ::
      ++  do-btc-data
        ^-  [(list effect:dk) kernel-state:dk]
        ?>  ?=([%btc-data *] command)
        =.  c.k  (add-btc-data:con p.command)
        `k
      --::+handle-command
    ::
    ++  handle-fact
      ~/  %handle-fact
      |=  [wir=wire eny=@ our=@ux now=@da =fact:dk]
      ^-  [(list effect:dk) kernel-state:dk]
      ~>  %slog.[0 (cat 3 'handle-fact: ' +<.fact)]
      ?:  init.a.k
        ::  kernel in init phase, fact ignored
        `k
      ?-    -.data.fact
          %heard-block
        (heard-block wir now p.data.fact eny)
      ::
          %heard-tx
        (heard-tx wir now p.data.fact eny)
      ::
          %heard-elders
        (heard-elders wir now p.data.fact)
      ==
      ::
      ++  do-mine
        ^-  [(list effect:dk) kernel-state:dk]
        ?.  mining.m.k
          `k
        ?:  no-keys-set:min
          ::~&  "cannot mine without first setting pubkey with %set-mining-key"
          `k
        =/  commit=block-commitment:t
          (block-commitment:page:t candidate-block.m.k)
        =/  zk-target  ~(target get:page:t candidate-block.m.k)
        =/  candidate-height=@  ~(height get:page:t candidate-block.m.k)
        =/  proof-version  (height-to-proof-version-legacy:con candidate-height)
        =/  zk-mine-start
          ?-  proof-version
            %0  [%0 commit zk-target pow-len:t]
            %1  [%1 commit zk-target pow-len:t]
            %2  [%2 commit zk-target pow-len:t]
            %3  [%3 commit zk-target pow-len:t]
            %4  ~|(%unexpected-v4-ai-in-zk-mine-start !!)
            %5  [%5 commit zk-target pow-len:t]
          ==
        =/  zk-effect  [%mine-zk zk-mine-start]
        :_  k
        ::  do-mine (new-heaviest-block / born) re-emits the ZK candidate, and
        ::  post-activation ALSO the %mine-ai candidate — the same block re-targeted
        ::  to the AI ASERT target (+build-ai-candidate) — matching the
        ::  candidate-update poke path, so AI miners re-target immediately here too.
        ?:  (gte candidate-height ai-pow-activation-height.constants.k)
          =/  ai-cand=page:t  (build-ai-candidate:con candidate-block.m.k shares.m.k)
          =/  ai-commit=block-commitment:t  (block-commitment:page:t ai-cand)
          =/  ai-target  ~(target get:page:t ai-cand)
          [[%mine-ai %4 ai-commit ai-target pow-len:t candidate-height] zk-effect ~]
        [zk-effect ~]
      ::
      ::  only send a %elders request for reasonable heights
      ++  missing-parent-effects
        |=  [=block-id:t block-height=page-number:t peer-id=@]
        ^-  (list effect:dk)
        ?~  highest-block-height.d.k
          ~|  %missing-parent-genesis-case :: below assertion should never trip
          ?>  ?=(~ heaviest-block.c.k)
          =/  log-message
            %+  rap  3
            :~  'missing-parent-effects: '
                'No genesis block but heard block with id '
               (to-b58:hash:t block-id)
               ': requesting genesis block'
            ==
          ~>  %slog.[0 log-message]
          [%request %block %by-height 0]~ :: ask for the genesis block, we don't have it
        ?:  (gth block-height +(u.highest-block-height.d.k))
          ::  ask for next-heaviest block, too far up for elders
          =/  log-message
            %+  rap  3
            :~  'missing-parent-effects: '
                'Heard block '
                (to-b58:hash:t block-id)
                ' at height '
                (rsh [3 2] (scot %ui block-height))
                ' but we only have blocks up to height '
                (rsh [3 2] (scot %ui u.highest-block-height.d.k))
                ': requesting next highest block.'
            ==
          ~>  %slog.[0 log-message]
          [%request %block %by-height +(u.highest-block-height.d.k)]~ :: ask for the next block by height
        :: ask for elders
        =/  log-message
          %+  rap  3
          :~  'missing-parent-effects: '
              'Potential reorg: requesting elders for block '
              (to-b58:hash:t block-id)
              ' at height '
              (rsh [3 2] (scot %ui block-height))
          ==
        ~>  %slog.[0 log-message]
        [%request %block %elders block-id peer-id]~ :: ask for elders
    ::
    ::  re-gossip retained mempool txs.
    ++  regossip-excluded-txs-effects
      ^-  (list effect:dk)
      %-  ~(rep h-in excluded-txs.c.k)
      |=  [=tx-id:t effects=(list effect:dk)]
      ^-  (list effect:dk)
      [[%gossip [%chain %new-head ~] %0 %heard-tx (got-raw-tx:con tx-id)] effects]
    ::
    ::  only if mining: re-gossip transactions included in block when block is fully validated
    ::  transactions can be absent after candidate filtering or block acceptance
    ++  regossip-block-txs-effects
      ~/  %regossip-block-txs-effects
      |=  =page:t
      ^-  (list effect:dk)
      ?:  no-keys-set:min  ~
      %-  ~(rep z-in ~(tx-ids get:page:t page))
      |=  [=tx-id:t effects=(list effect:dk)]
      ^-  (list effect:dk)
      =/  tx  (~(get h-by raw-txs.c.k) tx-id)
      ?~  tx  effects
      =/  fec=effect:dk  [%gossip [%mining %mining-regossip ~] %0 %heard-tx raw-tx.u.tx]
      [fec effects]
    ::
    ::  only if mining: regossip transactions included in candidate block
    ++  regossip-candidate-block-txs-effects
      ^-  (list effect:dk)
      (regossip-block-txs-effects candidate-block.m.k)
    --::  +poke
  --::  +kernel
--
:: churny churn 1
