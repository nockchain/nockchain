/=  transact  /common/tx-engine
/=  wutils  /apps/wallet/lib/utils
/=  wt  /apps/wallet/lib/types
/=  zo  /common/zoon
/=  bridge  /apps/bridge/types
::
::  Builds m-to-n transaction that can emit both simple PKH and multisig locks.
|_  bc=blockchain-constants:transact
+*  t  ~(. transact bc)
    utils  ~(. wutils %.y bc)
++  build
::>)  TODO: change the function signature to accept a set of notes
|=  $:  names=(list nname:transact)
        orders=(list order:wt)
        fee=coins:transact
        allow-low-fee=?
        sign-keys=(list schnorr-seckey:transact)
        refund-pkh=(unit hash:transact)
        get-note=$-(nname:transact nnote:transact)
        supplied-input-lock=(unit lock:transact)
        include-lock-data=?
        note-selection=selection-strategy:wt
        height=page-number:transact
    ==
|^
::  TODO: return the bundled transaction type
^-  transaction:wt
=+  orders-valid=(orders-valid orders)
?:  ?=(%.n -.orders-valid)
  ~|("One or more orders are invalid. Reason: {<p.orders-valid>}" !!)
=/  signer-pubkeys=(list schnorr-pubkey:transact)
  %+  turn  sign-keys
  |=  sk=schnorr-seckey:transact
  %-  from-sk:schnorr-pubkey:transact
  (to-atom:schnorr-seckey:transact sk)
?~  signer-pubkeys
  ~|("At least one signing key is required" !!)
=/  sender-pubkey=schnorr-pubkey:transact  i.signer-pubkeys
=/  sender-pkh=hash:transact  (hash:schnorr-pubkey:transact sender-pubkey)
=/  notes=(list nnote:transact)  (turn names get-note)
=/  ascending=?  ?=(%asc note-selection)
::  If all notes are v0
=/  [raw-spends=spends:v1:transact =witness-data:wt metadata=metadata:wt]
  ?:  (levy notes |=(=nnote:transact ?=(^ -.nnote)))
    ?~  refund-pkh
      ~|('Need to specify a refund address if spending from v0 notes. Use the `--refund-pkh` flag in the create-tx command' !!)
    =/  notes-v0=(list nnote:v0:transact)
      %+  turn  notes
      |=  =nnote:transact
      ?>  ?=(^ -.nnote)
      nnote
    =.  notes-v0
      %+  sort  notes-v0
      |=  [a=nnote:v0:transact b=nnote:v0:transact]
      ?:(ascending (lth assets.a assets.b) (gth assets.a assets.b))
    =/  refund-lock=lock:transact  [%pkh [m=1 (z-silt:zo ~[u.refund-pkh])]]~
    (create-spends-0 notes-v0 orders fee sender-pubkey refund-lock)
  ::  If all notes are v1
  ?:  (levy notes |=(=nnote:transact ?=(@ -.nnote)))
    =/  notes-v1=(list nnote-1:v1:transact)
      %+  turn  notes
      |=  =nnote:transact
      ?>  ?=(@ -.nnote)
      nnote
    =.  notes-v1
      %+  sort  notes-v1
      |=  [a=nnote-1:v1:transact b=nnote-1:v1:transact]
      ?:(ascending (lth assets.a assets.b) (gth assets.a assets.b))
    =/  multisig-lock-from-notes=(unit lock:transact)
      ::
      ::  ensure that all multisig locks are the same in the input notes
      |-
      ?~  notes-v1  ~
      ?^  lok=(multisig-lock i.notes-v1)
        =+  ref-fn=(first:nname:v1:transact (hash:lock:transact u.lok))
        ?:  %+  levy  `(list nnote-1:v1:transact)`notes-v1
            |=  note=nnote-1:v1:transact
            =(ref-fn ~(first-name get:nnote:transact note))
          lok
        ~|('Multisig detected in input. When a multisig is present, all inputs must share the same lock.' !!)
      $(notes-v1 t.notes-v1)
    =/  multisig-lock=(unit lock:transact)
      ?^  multisig-lock-from-notes
        multisig-lock-from-notes
      supplied-input-lock
    =/  refund-lock=lock:transact
      ?^  refund-pkh
        [%pkh [m=1 (z-silt:zo ~[u.refund-pkh])]]~
      %+  fall  multisig-lock
      [%pkh [m=1 (z-silt:zo ~[sender-pkh])]]~
    (create-spends-1 notes-v1 orders fee sender-pkh refund-lock supplied-input-lock)
::
~>  %slog.[0 'Notes must all be the same version!!!']  !!
::
=+  min-fee=(spends:estimate-fee:utils raw-spends inputs.metadata height)
:: uncomment to debug out of band fee estimation
:: =+  min-fee-ref=(calculate-min-fee:spends:transact (apply:transaction:wt witness-data raw-spends))
:: ~&  min-fee-est+min-fee
:: ~&  min-fee-ref+min-fee-ref
?:  (lth fee min-fee)
  ?:  =(allow-low-fee %.n)
    ~|("Min fee not met. This transaction requires at least: {(trip (format-ui:common:display:utils min-fee))} nicks" !!)
  %*  .  *transaction:wt
    name     (to-b58:hash:transact id:(new:raw-tx:v1:transact raw-spends))
    spends   raw-spends
    metadata  metadata
    witness-data  witness-data
  ==
%*  .  *transaction:wt
  name     (to-b58:hash:transact id:(new:raw-tx:v1:transact raw-spends))
  spends   raw-spends
  metadata  metadata
  witness-data  witness-data
==
::
::  helpers for building transaction metadata
::
++  put-output-metadata
  |=  [[first=hash:transact meta=lock-metadata:wt] out=output-lock-map:wt]
  ^-  output-lock-map:wt
  =/  previous=(unit lock-metadata:wt)  (~(get z-by:zo out) first)
  ?~  previous  (~(put z-by:zo out) first meta)
  ?:  =(u.previous meta)  out
  =/  old=lock-metadata:wt  u.previous
  ?.  &(?=(%1 -.old) ?=(%1 -.meta))
    ~|('Conflicting metadata for merged output' !!)
  ?:  ?=(%lock -.+.meta)
    ?:  ?=(%lock-root -.+.old)
      (~(put z-by:zo out) first meta)
    ?:  ?&  ?=(%lock -.+.old)
            =(lock.old lock.meta)
        ==
      ?.(include-data.meta out (~(put z-by:zo out) first meta))
    ~|('Conflicting metadata for merged output' !!)
  ?:  &(?=(%lock-root -.+.meta) ?=(%lock -.+.old))
    out
  ~|('Conflicting metadata for merged output' !!)
::
++  merge-output-metadata
  |=  [outputs=output-lock-map:wt addition=output-lock-map:wt]
  ^-  output-lock-map:wt
  %-  ~(rep z-by:zo addition)
  |=  [entry=[hash:transact lock-metadata:wt] out=_outputs]
  (put-output-metadata entry out)
::
++  update-metadata-0
  |=  $:  note=nnote:v0:transact
          metadata=metadata:wt
          addition=output-lock-map:wt
      ==
  ^-  metadata:wt
  ?>  ?=(%0 -.inputs.metadata)
  %=    metadata
      outputs
    (merge-output-metadata outputs.metadata addition)
  ::
      inputs
    :-  %0
    %-  ~(put z-by:zo p.inputs.metadata)
    [name.note sig.note]
  ==
::
++  update-metadata-1
  |=  $:  name=nname:transact
          metadata=metadata:wt
          addition=output-lock-map:wt
          =lock:transact
      ==
  ^-  metadata:wt
  ?>  ?=(%1 -.inputs.metadata)
  %=    metadata
      outputs
    (merge-output-metadata outputs.metadata addition)
  ::
      inputs
    :-  %1
    %-  ~(put z-by:zo p.inputs.metadata)
    ::  assert that the lock is a spend-condition
    ?>  ?=(^ -.lock)
    [name lock]
  ==
::
++  create-spends-0
  |=  $:  notes=(list nnote:v0:transact)
          orders=(list order:wt)
          fee=@
          pubkey=schnorr-pubkey:transact
          refund-lock=lock:transact
      ==
  ^-  [=spends:v1:transact witness-data:wt metadata:wt]
  =/  initial-state=spend-build-state:wt
    %*  .  *spend-build-state:wt
      fee      fee
      orders   orders
      wd       [%0 ~]
      metadata  [[%0 ~] ~]
    ==
  =/  final-state
    (process-spends-0 notes initial-state pubkey refund-lock)
  =+  remaining-orders=orders.final-state
  =+  remaining-fee=fee.final-state
  ?.  ?&  =(~ remaining-orders)
          =(0 remaining-fee)
      ==
    ~|('Insufficient funds to pay fee and gift' !!)
  =/  =spends:v1:transact
    (pin-withdrawal-sources (pin-deposit-sources spends.final-state))
  [spends (sign-spends spends wd.final-state) metadata.final-state]
::
++  process-spends-0
  |=  $:  notes=(list nnote:v0:transact)
          state=spend-build-state:wt
          pubkey=schnorr-pubkey:transact
          refund-lock=lock:transact
      ==
  ^-  spend-build-state:wt
  ?~  notes
    state
  =/  note  i.notes
  ?.  ?|  =(pubkeys.sig.note (z-silt:zo ~[pubkey]))
          ?&  =(1 m.sig.note)
              (~(has z-in:zo pubkeys.sig.note) pubkey)
          ==
      ==
    ~>  %slog.[0 'Note not spendable by signing key']  !!
  =/  [pending-orders=(list order:wt) specs=(list order:wt) remainder=@]
    (allocate-orders orders.state assets.note)
  =/  fee-portion=@  (min fee.state remainder)
  =/  new-fee=@  (sub fee.state fee-portion)
  =/  refund=@  (sub remainder fee-portion)
  =?  specs  !=(refund 0)
    [(build-refund-order refund refund-lock) specs]
  ?:  =(~ specs)
    %=  $
      notes   t.notes
    ==
  =/  [=seeds:v1:transact output-map=output-lock-map:wt]
    (seeds-from-specs specs note fee-portion)
  ?~  seeds
    ~|('No seeds were provided' !!)
  =/  spend=spend-0:v1:transact
    %*  .  *spend-0:v1:transact
      seeds  seeds
      fee    fee-portion
    ==
  %=  $
    notes          t.notes
    spends.state   (~(put z-by:zo spends.state) [name.note [%0 spend]])
    fee.state      new-fee
    orders.state   pending-orders
    metadata.state  (update-metadata-0 note metadata.state output-map)
  ==
::
++  create-spends-1
  |=  $:  notes=(list nnote-1:v1:transact)
          orders=(list order:wt)
          fee=@
          sender-pkh=hash:transact
          refund-lock=lock:transact
          supplied-input-lock=(unit lock:transact)
      ==
  ^-  [=spends:v1:transact witness-data:wt metadata:wt]
  =/  initial-state=spend-build-state:wt
    %*  .  *spend-build-state:wt
      fee      fee
      orders   orders
      wd       [%1 ~]
      metadata  [[%1 ~] ~]
    ==
  ::  Spread the fee evenly across the input notes so that every spent note
  ::  retains value for at least one output seed. A consensus spend requires
  ::  >=1 seed (validate-basic:spend-1), so a note whose entire value would go
  ::  to fee cannot be represented and was previously dropped uncredited --
  ::  leaving the fee unpaid (remaining-fee != 0) and the spend rejected. Charging
  ::  ~ceil(fee/n) per note keeps each note's fee-portion below its value.
  =/  num-notes=@  (lent notes)
  =/  withdrawal-gift=@
    %+  roll  orders
    |=  [ord=order:wt total=@]
    ?:  ?=(%bridge-withdrawal -.ord)
      (add total (order-gift ord))
    total
  ?:  ?&  (gth withdrawal-gift 0)
          (lth withdrawal-gift num-notes)
      ==
    ~|('Withdrawal recipient amount must cover a recipient seed in every spend' !!)
  =/  fee-alloc=(z-map:zo nname:transact @)
    (allocate-fees-1 notes fee)
  =/  final-state
    %:  process-spends-1
      notes  initial-state  fee-alloc  sender-pkh  refund-lock  supplied-input-lock
    ==
  =+  remaining-orders=orders.final-state
  =+  remaining-fee=fee.final-state
  ?.  ?&  =(~ remaining-orders)
          =(0 remaining-fee)
      ==
    ~|('Insufficient funds to pay fee and gift' !!)
  =/  =spends:v1:transact
    (pin-withdrawal-sources (pin-deposit-sources spends.final-state))
  [spends (sign-spends spends wd.final-state) metadata.final-state]
::
::  Water-fill total-fee across notes sorted by ascending assets, capping each
::  note to (assets - 1) so every v1 spend keeps at least one nick for an output
::  seed. Sorting ascending and recomputing ceil(rem-fee / rem-count) at every
::  step guarantees full fee coverage whenever sum(max(assets - 1, 0)) >= fee,
::  regardless of caller note-selection ordering or dust notes.
++  allocate-fees-1
  |=  [notes=(list nnote-1:v1:transact) total-fee=@]
  ^-  (z-map:zo nname:transact @)
  =/  sorted=(list nnote-1:v1:transact)
    %+  sort  notes
    |=  [a=nnote-1:v1:transact b=nnote-1:v1:transact]
    (lth assets.a assets.b)
  =/  rem-fee=@  total-fee
  =/  alloc=(z-map:zo nname:transact @)  *(z-map:zo nname:transact @)
  |-
  ?~  sorted
    alloc
  =/  tail-count=@  (lent t.sorted)
  =/  rem-count=@  +(tail-count)
  =/  fee-per-note=@  (div (add rem-fee tail-count) rem-count)
  =/  max-fee=@  ?:(=(0 assets.i.sorted) 0 (dec assets.i.sorted))
  =/  portion=@  (min rem-fee (min fee-per-note max-fee))
  %=  $
    sorted   t.sorted
    rem-fee  (sub rem-fee portion)
    alloc    (~(put z-by:zo alloc) [name.i.sorted portion])
  ==
::
++  process-spends-1
  |=  $:  notes=(list nnote-1:v1:transact)
          state=spend-build-state:wt
          fee-alloc=(z-map:zo nname:transact @)
          sender-pkh=hash:transact
          refund-lock=lock:transact
          supplied-input-lock=(unit lock:transact)
      ==
  ^-  spend-build-state:wt
  ?~  notes
    state
  =/  note  i.notes
  =/  nd=(unit note-data:v1:transact)
    ((soft note-data:v1:transact) note-data.note)
  ?~  nd
    ~>  %slog.[0 'error: note-data malformed in note!']  !!
  =/  resolved-lock=(unit spend-condition:transact)
    ?^  supplied-input-lock
      ((soft spend-condition:transact) u.supplied-input-lock)
    (pull:locks:utils [u.nd name.note (some sender-pkh)])
  ?~  resolved-lock
    =+  name-cord=(name:v1:display:utils name.note)
    ~|  "Error processing note {<name-cord>}. Reason: first-name did not correspond to a supported lock."  !!
  =/  pkh=(unit pkh:v1:transact)
    =/  input-lock=spend-condition:transact  u.resolved-lock
    |-
    ?~  input-lock
      ~
    ?:  ?=(%pkh -.i.input-lock)
      `+.i.input-lock
    $(input-lock t.input-lock)
  =/  signable=?
    ?~  pkh  %.y
    %+  levy  sign-keys
    |=  sk=schnorr-seckey:transact
    %-  ~(has z-in:zo h.u.pkh)
    %-  hash:schnorr-pubkey:transact
    %-  from-sk:schnorr-pubkey:transact
    (to-atom:schnorr-seckey:transact sk)
  ?.  signable
    ~|  ^-  @t
        ;:  (cury cat 3)
            'One or more of the provided signing keys is not required by note '
            (name:v1:display:utils name.note)
            '.'
        ==
    !!
  =/  input-lock=lock:transact  u.resolved-lock
  ::  Take this note's even share of the fee first, capped to leave at least one
  ::  nick for an output seed (a v1 spend must carry >=1 seed). The gift is then
  ::  drawn from what remains and any leftover becomes change. This keeps every
  ::  spent note representable instead of stranding a fee-only note (which was
  ::  previously dropped uncredited, leaving the fee unpaid and the tx rejected).
  =/  fee-share=@  (fall (~(get z-by:zo fee-alloc) name.note) 0)
  =/  max-fee=@  ?:(=(0 assets.note) 0 (dec assets.note))
  =/  fee-portion=@  (min fee.state (min fee-share max-fee))
  =/  new-fee=@  (sub fee.state fee-portion)
  =/  after-fee=@  (sub assets.note fee-portion)
  ::  Reserve one recipient nick for every remaining bridge-note spend. A
  ::  refund-only spend has no recipient pin anchoring it to the payout.
  =/  remaining-withdrawal=@
    %+  roll  orders.state
    |=  [ord=order:wt total=@]
    ?:  ?=(%bridge-withdrawal -.ord)
      (add total (order-gift ord))
    total
  =/  available-for-orders=@
    ?:  =(0 remaining-withdrawal)
      after-fee
    (min after-fee (sub remaining-withdrawal (lent t.notes)))
  =/  allocation  (allocate-orders orders.state available-for-orders)
  =/  [pending-orders=(list order:wt) specs=(list order:wt) refund=@]
    allocation
  =.  refund  (add refund (sub after-fee available-for-orders))
  =/  specs-with-refund=(list order:wt)
    ?:  =(refund 0)
      specs
    [(build-refund-order refund refund-lock) specs]
  =/  [=seeds:v1:transact output-map=output-lock-map:wt]
    (seeds-from-specs specs-with-refund note fee-portion)
  ?~  seeds
    ~|('No seeds were provided' !!)
  =/  bythos-active=?
    (gte origin-page.note bythos-phase.bc)
  =/  lmp=lock-merkle-proof:transact
    ?:  bythos-active
      (build-lock-merkle-proof-full:lock:transact input-lock 1)
    (build-lock-merkle-proof-stub:lock:transact input-lock 1)
  =/  spend=spend-1:v1:transact
    %*  .  *spend-1:v1:transact
      seeds  seeds
      fee    fee-portion
    ==
  =.  witness.spend
    %*  .  *witness:transact
      lmp  lmp
    ==
  %=  $
    notes          t.notes
    spends.state   (~(put z-by:zo spends.state) [name.note [%1 spend]])
    fee.state      new-fee
    orders.state   pending-orders
    metadata.state  (update-metadata-1 name.note metadata.state output-map input-lock)
  ==
::
::  +pin-deposit-sources: bind each bridge deposit's seeds to its output
::
::    Bind each deposit seed's output-source to the assembled output before
::    +sign-spends, since output-source is part of the signed seed.
::
++  pin-deposit-sources
  |=  sps=spends:v1:transact
  ^-  spends:v1:transact
  =/  all-seeds=(list seed:v1:transact)
    %-  zing
    %+  turn  ~(val z-by:zo sps)
    |=  sp=spend:v1:transact
    ?-  -.sp
      %0  ~(tap z-in:zo seeds.+.sp)
      %1  ~(tap z-in:zo seeds.+.sp)
    ==
  =/  deposit-roots=(list hash:transact)
    %~  tap  z-in:zo
    %-  z-silt:zo
    %+  murn  all-seeds
    |=  sed=seed:v1:transact
    ?.  (~(has z-by:zo note-data.sed) %bridge)  ~
    `lock-root.sed
  ?~  deposit-roots  sps
  =/  sources=(z-map:zo hash:transact source:transact)
    %-  ~(gas z-by:zo *(z-map:zo hash:transact source:transact))
    %+  turn  deposit-roots
    |=  root=hash:transact
    =/  merged=(list seed:v1:transact)
      (skim all-seeds |=(sed=seed:v1:transact =(root lock-root.sed)))
    =/  entries=(list (unit *))
      %+  turn  merged
      |=(sed=seed:v1:transact (~(get z-by:zo note-data.sed) %bridge))
    ?>  ?=(^ entries)
    ?.  (levy t.entries |=(e=(unit *) =(e i.entries)))
      ~|  'Every payment to a bridge deposit address in a transaction must belong to the one deposit. The bridge credits a deposit only with seeds carrying its %bridge entry, so any other payment there would stay in the bridge wallet.'
      !!
    :-  root
    :_  %.n
    %-  hash:seeds:v1:transact
    %-  ~(gas z-in:zo *seeds:v1:transact)
    (turn merged |=(sed=seed:v1:transact sed(output-source ~)))
  =/  pin
    |=  =seeds:v1:transact
    ^-  seeds:v1:transact
    %-  ~(gas z-in:zo *seeds:v1:transact)
    %+  turn  ~(tap z-in:zo seeds)
    |=  sed=seed:v1:transact
    sed(output-source (~(get z-by:zo sources) lock-root.sed))
  %-  ~(run z-by:zo sps)
  |=  sp=spend:v1:transact
  ^-  spend:v1:transact
  ?-  -.sp
    %0  [%0 +.sp(seeds (pin seeds.+.sp))]
    %1  [%1 +.sp(seeds (pin seeds.+.sp))]
  ==
::
::  A withdrawal signs both the recipient payment and any refund. Pin every
::  output root before signing so neither output can be changed by assembling
::  the signed spends with other spends or by omitting some signed spends.
::
++  pin-withdrawal-sources
  |=  sps=spends:v1:transact
  ^-  spends:v1:transact
  =/  all-seeds=(list seed:v1:transact)
    %-  zing
    %+  turn  ~(val z-by:zo sps)
    |=  sp=spend:v1:transact
    ?-  -.sp
      %0  ~(tap z-in:zo seeds.+.sp)
      %1  ~(tap z-in:zo seeds.+.sp)
    ==
  ?.  (lien all-seeds |=(sed=seed:v1:transact (~(has z-by:zo note-data.sed) %bridge-w)))
    sps
  =/  roots=(z-set:zo hash:transact)
    %-  z-silt:zo
    (turn all-seeds |=(sed=seed:v1:transact lock-root.sed))
  =/  sources=(z-map:zo hash:transact source:transact)
    %-  ~(gas z-by:zo *(z-map:zo hash:transact source:transact))
    %+  turn  ~(tap z-in:zo roots)
    |=  root=hash:transact
    =/  merged=(list seed:v1:transact)
      (skim all-seeds |=(sed=seed:v1:transact =(root lock-root.sed)))
    :-  root
    :_  %.n
    %-  hash:seeds:v1:transact
    %-  ~(gas z-in:zo *seeds:v1:transact)
    (turn merged |=(sed=seed:v1:transact sed(output-source ~)))
  =/  pin
    |=  =seeds:v1:transact
    ^-  seeds:v1:transact
    %-  ~(gas z-in:zo *seeds:v1:transact)
    %+  turn  ~(tap z-in:zo seeds)
    |=  sed=seed:v1:transact
    sed(output-source (~(get z-by:zo sources) lock-root.sed))
  %-  ~(run z-by:zo sps)
  |=  sp=spend:v1:transact
  ^-  spend:v1:transact
  ?-  -.sp
    %0  [%0 +.sp(seeds (pin seeds.+.sp))]
    %1  [%1 +.sp(seeds (pin seeds.+.sp))]
  ==
::
++  sign-spends
  |=  [sps=spends:v1:transact wd=witness-data:wt]
  ^-  witness-data:wt
  %+  roll  ~(tap z-by:zo sps)
  |=  [[name=nname:transact sp=spend:v1:transact] acc=_wd]
  (sign-spend name sp acc)
::
++  sign-spend
  |=  [name=nname:transact =spend:v1:transact wd=witness-data:wt]
  ^-  witness-data:wt
  ?-    -.spend
      %0
    ?>  ?=(%0 -.wd)
    :-  %0
    %+  ~(put z-by:zo p.wd)
      name
    =+  sig-hash=(sig-hash:spend:v1:transact spend)
    %+  roll  sign-keys
    |=  $:  sk=schnorr-seckey:transact
            acc=_signature.spend
        ==
    (sign:signature:transact acc sk sig-hash)
  ::
      %1
    ?>  ?=(%1 -.wd)
    :-  %1
    %+  ~(put z-by:zo p.wd)
      name
    =+  sig-hash=(sig-hash:spend:v1:transact spend)
    %+  roll  sign-keys
    |=  $:  sk=schnorr-seckey:transact
            acc=_witness.spend
        ==
    (sign:witness:transact acc sk sig-hash)
  ==
::
++  allocate-orders
  |=  [orders=(list order:wt) assets=@]
  ^-  [orders=(list order:wt) specs=(list order:wt) remainder=@]
  %+  roll  orders
  |=  $:  ord=order:wt
          next-orders=(list order:wt)
          out-orders=(list order:wt)
          rem=_assets
      ==
  ?:  =(0 rem)
    [[ord next-orders] out-orders rem]
  =/  gift-out  (order-gift ord)
  =/  take=@  (min gift-out rem)
  =.  rem  (sub rem take)
  =.  out-orders  [(with-gift ord take) out-orders]
  =?  next-orders  (lth take gift-out)
    [(with-gift ord (sub gift-out take)) next-orders]
  [next-orders out-orders rem]
::
++  seeds-from-specs
  |=  $:  specs=(list order:wt)
          note=nnote:transact
          fee-portion=@
      ==
  ^-  [seeds:v1:transact output-lock-map:wt]
  =;  [seeds=(list seed:v1:transact) total-gifts=@ =output-lock-map:wt]
    ?.  =(assets.note (add total-gifts fee-portion))
      ~&  [assets+assets.note total-gifts+total-gifts fee-portion+fee-portion]
      ~|  "assets in must equal gift + fee + refund"  !!
    [(z-silt:zo seeds) output-lock-map]
  %+  roll  specs
  |=  $:  spec=order:wt
          seeds=(list seed:v1:transact)
          gifts=@
          =output-lock-map:wt
      ==
  =/  metadata=lock-metadata-1:wt  (extract-metadata spec)
  =?  include-lock-data  ?=(%multisig -.spec)
    %.y
  =|  nd=note-data:v1:transact
  =/  [lock-root=hash:transact nd=note-data:v1:transact]
    ?-    -.+.metadata
        %lock
      =?  nd  include-lock-data
        %-  ~(put z-by:zo nd)
        [%lock ^-(lock-data:wt [%0 lock.metadata])]
      [(hash:lock:transact lock.metadata) nd]
    ::
        %lock-root
      [root.metadata nd]
    ::
        %bridge-deposit
      :-  root.metadata
      %-  ~(put z-by:zo nd)
      [%bridge [%0 %base (evm-address-to-based:bridge evm-addr.metadata)]]
    ::
        %bridge-withdrawal
      :-  root.metadata
      %-  ~(put z-by:zo nd)
      [%bridge-w [%0 beid.metadata base-hash.metadata root.metadata base-batch-end.metadata]]
    ==
  =/  seed=seed:v1:transact
    :*  output-source=~
        lock-root=lock-root
        note-data=nd
        gift=(order-gift spec)
        parent-hash=(hash:nnote:transact note)
    ==
  :*  [seed seeds]
      (add gifts (order-gift spec))
      (put-output-metadata [(first:nname:transact lock-root.seed) metadata] output-lock-map)
  ==
::
++  orders-valid
  |=  orders=(list order:wt)
  ^-  (reason:transact ~)
  ?:  =(0 (lent orders))
    [%.n 'cannot create transaction with no orders']
  =|  num-bridge-orders=@
  |-
  ?~  orders
    ?:  (gth num-bridge-orders 1)
      [%.n %bridge-orders-exceeds-one]
    [%.y ~]
  =/  ord=order:wt  i.orders
  ?-    -.ord
      %pkh
    ?:  =(0 gift.ord)
      [%.n %gift-cannot-be-zero]
    $(orders t.orders)
  ::
      %multisig
    =/  participants=(list hash:transact)  participants.ord
    =/  unique=@ud
      ~(wyt z-in:zo (z-silt:zo participants))
    ?:  =(participants ~)
      [%.n 'Multisig order must include at least one participant']
    ?:  (lte threshold.ord 0)
      [%.n 'Multisig threshold must be greater than zero']
    ?:  (gth threshold.ord (lent participants))
      [%.n 'Multisig threshold cannot exceed number of participants']
    ?:  (lth unique (lent participants))
      [%.n 'Multisig participants must be unique']
    ?:  =(0 gift.ord)
      [%.n 'order must include a gift greater than 0']
    $(orders t.orders)
  ::
     %bridge-deposit
   ?.  (gte gift.ord (mul *minimum-event-nocks:bridge nicks-per-nock:transact))
     [%.n %gift-amount-is-less-than-minimum-bridge-deposit]
   $(orders t.orders, num-bridge-orders +(num-bridge-orders))
  ::
     %bridge-withdrawal
    ?:  =(0 gift.ord)
      [%.n %gift-cannot-be-zero]
    $(orders t.orders)
  ::
     %lock-root
    ?:  =(0 gift.ord)
      [%.n %gift-cannot-be-zero]
    $(orders t.orders)
  ==
::
++  order-gift
  |=  ord=order:wt
  ^-  coins:transact
  ?-    -.ord
      %pkh       gift.ord
      %multisig  gift.ord
      %lock-root  gift.ord
      %bridge-deposit  gift.ord
      %bridge-withdrawal  gift.ord
    ==
::
++  with-gift
  |=  [ord=order:wt gift=coins:transact]
  ^-  order:wt
  ?-    -.ord
      %pkh       ord(gift gift)
      %multisig  ord(gift gift)
      %lock-root  ord(gift gift)
      %bridge-deposit  ord(gift gift)
      %bridge-withdrawal  ord(gift gift)
    ==
::
++  extract-metadata
  |=  ord=order:wt
  ^-  lock-metadata-1:wt
  :-  %1
  ?-    -.ord
      %bridge-deposit
    [%bridge-deposit root=root.ord evm-addr=evm-addr.ord]
  ::
      %bridge-withdrawal
    [%bridge-withdrawal root=root.ord beid=(from-atom:blist:bridge base-event-id.ord) base-hash=base-hash.ord base-batch-end=base-batch-end.ord]
  ::
      %lock-root
    [%lock-root root=root.ord]
  ::
      %pkh
    [%lock [%pkh [m=1 (z-silt:zo ~[recipient.ord])]]~ include-lock-data]
    ::
      %multisig
    =/  participants=(list hash:transact)  participants.ord
    =/  allowed=(z-set:zo hash:transact)  (z-silt:zo participants)
    [%lock [%pkh [m=threshold.ord allowed]]~ include-data=%.y]
  ==
::
++  order-from-lock
  |=  [lok=lock:transact gift=@]
  ^-  (unit order:wt)
  ?@  -.lok  ~
  =/  primitive=lock-primitive:transact  i.lok
  ?.  ?=(%pkh -.primitive)
    ~
  =/  threshold=@  m.primitive
  =/  allowed=(z-set:zo hash:transact)  h.primitive
  =/  participants=(list hash:transact)  ~(tap z-in:zo allowed)
  ?~  participants
    ~|('Invalid lock, no participants specified.' !!)
  ?:  &(=(threshold 1) =(1 (lent participants)))
    (some [%pkh recipient=i.participants gift=gift])
  (some [%multisig threshold=threshold participants=participants gift=gift])
::
++  build-refund-order
  |=  [refund=@ refund-lock=lock:transact]
  ^-  order:wt
  ?~  parsed=(order-from-lock [refund-lock refund])
    ~|('Unsupported owner lock for refund; please specify --refund-pkh' !!)
  u.parsed
::
++  multisig-lock
 |=  note=nnote-1:v1:transact
 ^-  (unit lock:transact)
 ?~  lock-noun=(~(get z-by:zo note-data.note) %lock)
   ~
 ?~  soft-lock=((soft lock-data:wt) u.lock-noun)
   ~>  %slog.[0 'lock data in note is malformed']  ~
 =+  pulled=lock.u.soft-lock
 ?@  -.pulled
   ~
 ?:  !=(1 (lent pulled))
   ~
 =/  lp=lock-primitive:transact  -.pulled
 ?.  ?=(%pkh -.lp)
   ~
 ?:  =(1 ~(wyt z-in:zo h.lp))
   ~
  `pulled
::
--
--
