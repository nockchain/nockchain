/=  s10  /apps/wallet/lib/s10
/=  m  /common/markdown/types
/=  md  /common/markdown/markdown
/=  transact  /common/tx-engine
/=  bridge  /apps/bridge/types
/=  zo  /common/zoon
/=  *   /common/zose
/=  *  /common/zeke
/=  wt  /apps/wallet/lib/types
~%  %wallet-utils  ..ut  ~
|_  [bug=? bc=blockchain-constants:transact]
+*  t  ~(. transact bc)
::
::  print helpers
++  warn
  |*  meg=tape
  |*  *
  ?.  bug  +<
  ~>  %slog.[1 (cat 3 'wallet: warning: ' (crip meg))]
  +<
::
++  debug
  |*  meg=tape
  |*  *
  ?.  bug  +<
  ~>  %slog.[2 (cat 3 'wallet: debug: ' (crip meg))]
  +<
::
::  markdown rendering
++  print
  |=  nodes=markdown:m
  ^-  (list effect:wt)
  ~[(make-markdown-effect nodes)]
::
++  make-markdown-effect
  |=  nodes=markdown:m
  [%markdown (crip (en:md nodes))]
::
::  Wallet-file admission, independent of the network's transaction rules.
++  max-tx-file-bytes  4.194.304
++  tx-shape-within-limits
  |=  payload=*
  ^-  ?
  =/  remaining=@  1.048.576
  =/  bytes=@  8.388.608
  =/  todo=(list [val=* depth=@])  ~[[payload 0]]
  |-
  ?~  todo  %.y
  ?:  |(=(0 remaining) (gth depth.i.todo 4.096))  %.n
  =.  remaining  (dec remaining)
  =/  val=*  val.i.todo
  ?@  val
    =/  width=@  (met 3 val)
    ?:  (gth width bytes)  %.n
    $(todo t.todo, bytes (sub bytes width))
  =/  depth=@  +(depth.i.todo)
  $(todo [[-.val depth] [+.val depth] t.todo])
::
++  valid-transaction-name
  |=  nam=@t
  ^-  ?
  ?:  |(=(nam '') (gth (met 3 nam) 252))  %.n
  =/  decoded=(unit @c)  (mole |.((taft nam)))
  ?~  decoded  %.n
  =/  chars=(list @c)  (rip 5 u.decoded)
  ?.  =(~ (find ~[46 46] chars))  %.n
  %+  levy  chars
  |=  ch=@c
  ?:  ?|  (lth ch 32)
          =(47 ch)
          =(92 ch)
          &((gte ch 127) (lte ch 159))
          =(ch 0x61c)
          =(ch 0x200e)
          =(ch 0x200f)
          &((gte ch 0x202a) (lte ch 0x202e))
          &((gte ch 0x2066) (lte ch 0x2069))
          &((gte ch 0xd800) (lte ch 0xdfff))
          (gth ch 0x10.ffff)
      ==
    %.n
  %.y
::
+$  tx-output
  [seds=(list seed:v1:transact) assets=@ data=note-data:v1:transact]
+$  tx-outputs  (z-map:zo hash:transact tx-output)
::
::  Group only once. Unlike tx:new, the wallet does not rebuild and rehash
::  a root's growing seed set on every insertion.
++  group-tx-outputs
  |=  sps=spends:v1:transact
  ^-  (unit tx-outputs)
  =/  initial=(unit tx-outputs)  `~
  %+  roll  ~(val z-by:zo sps)
  |=  [sp=spend:v1:transact groups=_initial]
  ?~  groups  ~
  =/  seds=seeds:v1:transact
    ?-  -.sp
      %0  seeds.+.sp
      %1  seeds.+.sp
    ==
  ?:  =(~ seds)  ~
  ::  The seed fold can fail even though its initial group map is present.
  =/  seed-state=(unit tx-outputs)  groups
  %-  ~(rep z-in:zo seds)
  |=  [sed=seed:v1:transact acc=_seed-state]
  ?~  acc  ~
  =/  root=hash:transact  lock-root.sed
  =/  out=tx-output  (fall (~(get z-by:zo u.acc) root) *tx-output)
  =/  compatible=?
    %+  levy  ~(tap z-by:zo note-data.sed)
    |=  [tag=@tas val=*]
    ?~  previous=(~(get z-by:zo data.out) tag)  %.y
    =(val u.previous)
  ?.  compatible  ~
  :-  ~
  %+  ~(put z-by:zo u.acc)  root
  :*  [sed seds.out]
      (add assets.out gift.sed)
      (~(uni z-by:zo data.out) note-data.sed)
  ==
::
++  output-metadata-matches
  |=  [meta=lock-metadata:wt root=hash:transact out=tx-output]
  ^-  ?
  =?  meta  ?=(^ -.meta)  [%1 %lock meta]
  ?>  ?=(@ -.meta)
  =/  nd=note-data:v1:transact  data.out
  =/  normalized=seeds:v1:transact
    %-  z-silt:zo
    (turn seds.out |=(sed=seed:v1:transact sed(output-source ~)))
  =/  expected-source=source:transact  [(hash:seeds:v1:transact normalized) %.n]
  ?.  %+  levy  seds.out
      |=  sed=seed:v1:transact
      ?~(output-source.sed %.y =(u.output-source.sed expected-source))
    %.n
  =/  lok  (~(get z-by:zo nd) %lock)
  =/  dep  (~(get z-by:zo nd) %bridge)
  =/  wit  (~(get z-by:zo nd) %bridge-w)
  ?-  -.+.meta
      %lock
    ?&  =(~ dep)
        =(~ wit)
        =/  hashed=(unit hash:transact)
          (mole |.((hash:lock:transact lock.meta)))
        ?~  hashed  %.n
        =(u.hashed root)
        ?.(include-data.meta =(~ lok) =(lok [~ %0 lock.meta]))
    ==
      %lock-root
    ?&(=(root root.meta) =(~ lok) =(~ dep) =(~ wit))
      %bridge-deposit
    ?&  =(root root.meta)
        =(~ lok)
        =(~ wit)
        (lth evm-addr.meta (bex 160))
        =(dep [~ %0 %base (evm-address-to-based:bridge evm-addr.meta)])
        %+  levy  seds.out
        |=  sed=seed:v1:transact
        ?&  =((~(get z-by:zo note-data.sed) %bridge) dep)
            =(output-source.sed [~ expected-source])
        ==
    ==
      %bridge-withdrawal
    ?&  =(root root.meta)
        =(~ lok)
        =(~ dep)
        =(wit [~ %0 beid.meta base-hash.meta root.meta base-batch-end.meta])
        %+  levy  seds.out
        |=  sed=seed:v1:transact
        ?&  =((~(get z-by:zo note-data.sed) %bridge-w) wit)
            =(output-source.sed [~ expected-source])
        ==
    ==
  ==
::
++  tx-output-metadata-valid
  |=  [groups=tx-outputs metadata=output-lock-map:wt]
  ^-  ?
  ?.  =(~(wyt z-by:zo groups) ~(wyt z-by:zo metadata))  %.n
  %+  levy  ~(tap z-by:zo groups)
  |=  [root=hash:transact out=tx-output]
  =/  meta  (~(get z-by:zo metadata) (first:nname:transact root))
  ?~  meta  %.n
  (output-metadata-matches u.meta root out)
::
++  tx-output-notes
  |=  [groups=tx-outputs height=page-number:transact]
  ^-  (list nnote-1:v1:transact)
  %+  turn  ~(tap z-by:zo groups)
  |=  [root=hash:transact out=tx-output]
  =/  normalized=seeds:v1:transact
    %-  z-silt:zo
    (turn seds.out |=(sed=seed:v1:transact sed(output-source ~)))
  =/  src=source:transact  [(hash:seeds:v1:transact normalized) %.n]
  %*  .  *nnote-1:v1:transact
    version      %1
    origin-page  height
    name         (new-v1:nname:v1:transact root src)
    note-data    data.out
    assets       assets.out
  ==
::
++  lmp-condition
  |=  lmp=lock-merkle-proof:v1:transact
  ^-  spend-condition:transact
  ?:  ?=([%full * * *] lmp)
    =+  [ver sc ax mp]=lmp
    sc
  =+  [sc ax mp]=lmp
  sc
::
++  committed-condition
  |=  [lmp=lock-merkle-proof:v1:transact first-name=hash:transact]
  ^-  (unit spend-condition:transact)
  =/  sc=spend-condition:transact  (lmp-condition lmp)
  ?~  sc  ~
  ::  Mirror only the 014-aletheia fund note's authorization exception.
  =/  valid=?
    ?:  =(first-name fund-note-firstname:transact)
      =((hash:lock:transact sc) protocol-fund-address:transact)
    (check:lock-merkle-proof:v1:transact lmp first-name)
  ?.(valid ~ `sc)
::
++  valid-signer
  |=  pk=schnorr-pubkey:transact
  ^-  ?
  ?&  =(%.n inf.pk)
      !=(pk a-id:curve:cheetah)
      (validate:schnorr-pubkey:transact pk)
  ==
::
++  tx-inputs-valid
  |=  [tx=transaction:wt get-note=$-(nname:transact nnote:transact) check-sigs=?]
  ^-  ?
  =/  sps=spends:v1:transact  spends.tx
  =/  im=input-metadata:wt  inputs.metadata.tx
  =/  wd=witness-data:wt  witness-data.tx
  =/  count=@  ~(wyt z-by:zo sps)
  ?:  =(0 count)  %.n
  ?-  -.im
      %0
    ?.  ?=(%0 -.wd)  %.n
    ?.  &(=(count ~(wyt z-by:zo p.im)) =(count ~(wyt z-by:zo p.wd)))  %.n
    %+  levy  ~(tap z-by:zo sps)
    |=  [nn=nname:transact sp=spend:v1:transact]
    ?.  ?=(%0 -.sp)  %.n
    =/  ml=(unit sig:v0:transact)  (~(get z-by:zo p.im) nn)
    =/  sg=(unit signature:transact)  (~(get z-by:zo p.wd) nn)
    ?~  ml  %.n
    ?~  sg  %.n
    =/  lok=sig:v0:transact  u.ml
    ?.  (based:sig:v0:transact lok)  %.n
    =/  seeds-list=(list seed:v1:transact)  ~(tap z-in:zo seeds.+.sp)
    ?~  seeds-list  %.n
    =/  expected-parent=hash:transact  parent-hash.i.seeds-list
    ?.  %+  levy  t.seeds-list
        |=(s=seed:v1:transact =(parent-hash.s expected-parent))
      %.n
    =/  known=(unit nnote:transact)  (mole |.((get-note nn)))
    =/  matches=?
      ?~  known  %.y
      ?.  ?=(^ -.u.known)  %.n
      ?&  =(nn name.u.known)
          =(sig.u.known lok)
          =(expected-parent (hash:nnote:v0:transact u.known))
          (check-gifts-and-fee:spend:v1:transact sp u.known)
      ==
    ?&  matches
        ?|  =(-.nn (first:new:nname:v0:t lok %.n))
            =(-.nn (first:new:nname:v0:t lok %.y))
        ==
        (based:signature:v0:transact u.sg)
        %+  levy  ~(tap z-by:zo u.sg)
        |=  [pk=schnorr-pubkey:transact sg=schnorr-signature:transact]
        ?&  (~(has z-in:zo pubkeys.lok) pk)
            (valid-signer pk)
        ==
        ?|  =(%.n check-sigs)
            =(~ u.sg)
            (verify-signatures:spend-0:v1:transact +.sp(signature u.sg))
        ==
    ==
  ::
      %1
    ?.  ?=(%1 -.wd)  %.n
    ?.  &(=(count ~(wyt z-by:zo p.im)) =(count ~(wyt z-by:zo p.wd)))  %.n
    %+  levy  ~(tap z-by:zo sps)
    |=  [nn=nname:transact sp=spend:v1:transact]
    ?.  ?=(%1 -.sp)  %.n
    =/  meta=(unit spend-condition:transact)  (~(get z-by:zo p.im) nn)
    =/  wit=(unit witness:transact)  (~(get z-by:zo p.wd) nn)
    ?~  meta  %.n
    ?~  wit  %.n
    =/  lmp=lock-merkle-proof:v1:transact  lmp.witness.+.sp
    ?.  ?&  =(lmp lmp.u.wit)
            (based:witness:transact u.wit)
        ==
      %.n
    =/  sc=(unit spend-condition:transact)  (committed-condition lmp -.nn)
    ?~  sc  %.n
    ?.  =(u.meta u.sc)  %.n
    =/  seeds-list=(list seed:v1:transact)  ~(tap z-in:zo seeds.+.sp)
    ?~  seeds-list  %.n
    =/  expected-parent=hash:transact  parent-hash.i.seeds-list
    ?.  %+  levy  t.seeds-list
        |=(s=seed:v1:transact =(parent-hash.s expected-parent))
      %.n
    =/  known=(unit nnote:transact)  (mole |.((get-note nn)))
    =/  note-matches=?
      ?~  known  %.y
      ?.  ?=(@ -.u.known)  %.n
      ?.  =(%1 version.u.known)  %.n
      ?&  =(nn name.u.known)
          (verify-parent-hashes:spend-1:v1:transact +.sp u.known)
          (check-gifts-and-fee:spend:v1:transact sp u.known)
      ==
    ?.  note-matches  %.n
    ?:  =(~ pkh.u.wit)  %.y
    =/  keys=(z-set:zo hash:transact)  ~(key z-by:zo pkh.u.wit)
    ?&  (lien u.sc |=(lp=lock-primitive:transact ?=(%pkh -.lp)))
        %+  levy  u.sc
        |=  lp=lock-primitive:transact
        ?.  ?=(%pkh -.lp)  %.y
        ?&  (lte ~(wyt z-in:zo keys) m.lp)
            =(~ (~(dif z-in:zo keys) h.lp))
        ==
        %+  levy  ~(tap z-by:zo pkh.u.wit)
        |=  [h=hash:transact pk=schnorr-pubkey:transact sg=schnorr-signature:transact]
        ?&  (valid-signer pk)
            =(h (hash:schnorr-pubkey:transact pk))
        ==
        ?|  =(%.n check-sigs)
            (verify-signatures:spend-1:v1:transact +.sp(witness u.wit))
        ==
    ==
  ==
::
++  check-transaction
  |=  [tx=transaction:wt get-note=$-(nname:transact nnote:transact) check-sigs=?]
  ^-  $%([%& groups=tx-outputs] [%| reason=@t])
  ?.  (valid-transaction-name name.tx)
    [%.n 'Invalid transaction name.']
  ?.  (based:spends:v1:transact spends.tx)
    [%.n 'Invalid transaction spends.']
  =/  outs=(unit tx-outputs)  (group-tx-outputs spends.tx)
  ?~  outs
    [%.n 'Missing seeds or conflicting note-data on a merged transaction output.']
  ?.  (tx-output-metadata-valid u.outs outputs.metadata.tx)
    [%.n 'Output metadata does not match committed transaction outputs.']
  ?.  (tx-inputs-valid tx get-note check-sigs)
    [%.n 'Input metadata or witness does not match committed transaction spends.']
  [%.y u.outs]
::
++  estimate-fee
  |%
  ::  Commonly used constants
  ::  - 13 leaves for the key which is a schnorr-pubkey:
  ::    - 6 for x, 6 for y, 1 for inf flag
  ::  - 16 leaves for the signature
  ++  pubkey-count  13
  ++  signature-count  16
  ++  hash-count  5
  ++  pkh-spend
    |=  $:  =note-data:t
            num-input-notes=@
            m=@
            signers=(z-set:zo schnorr-pubkey:t)
        ==
    =/  seed-count=@
      =/  data-size=@
        %-  num-of-leaves:shape
        %-  ~(rep z-by:zo note-data)
        |=  [[k=@tas v=*] tree=*]
        [k v tree]
      ::  each seed is a spend from an input note into output note(s).
      ::  note-data is attached to the output of each seed.
      ::  note-data size is calculated from the inputs even though it should not be.
      (mul data-size num-input-notes)
    =/  witness-count=@
      =/  pkh-count
        =/  num-sigs-required  (mul m num-input-notes)
        (map-words num-sigs-required hash-count (add signature-count pubkey-count))
      =/  lmp-count
        ::  1 for the sig at the end of the list, 1 for the number of signers (m),
        ::  added to the number of leaves in the set of valid signers
        =/  pkh-spend-condition  :(add 1 1 (set-words hash-count pubkey-count))
        =/  merk-proof  (add hash-count 1)
        =/  axis-count  1
        :(add pkh-spend-condition merk-proof axis-count)
      :(add hax-count=1 tim-count=1 pkh-count lmp-count)
    =/  fee  (mul base-fee.bc (add witness-count seed-count))
    (max fee min-fee.data.bc)
  ::
  ++  transaction
    |=  [=transaction:wt page-num=page-number:transact]
    (spends spends.transaction inputs.metadata.transaction page-num)
  ++  spends
    |=  [raw-spends=spends:v1:transact =input-metadata:wt page-num=page-number:transact]
    =/  bythos-active=?  (gte page-num bythos-phase.bc)
    =/  seeds-count=@
      :: count seeds against the tx-engine instance already bound to this wallet's constants
      (count-seed-words:spends:t [raw-spends page-num])
    =/  witness-count=@
      (count-witness-words [raw-spends input-metadata page-num])
    ::  match consensus formula:
    ::    - pre-bythos: legacy base-fee (2x current base-fee), no input discount
    ::    - post-bythos: configured base-fee with discounted input fees
    =/  effective-base-fee=@  ?:(bythos-active base-fee.bc (mul 2 base-fee.bc))
    =/  witness-divisor=@  ?:(bythos-active input-fee-divisor.bc 1)
    =/  seed-fee=@  (mul seeds-count effective-base-fee)
    =/  witness-fee=@  (div (mul witness-count effective-base-fee) witness-divisor)
    =/  word-fee=@  (add seed-fee witness-fee)
    (max word-fee min-fee.data.bc)
  ::
  ++  count-witness-words-raw
    |=  [raw-spends=spends:v1:transact =input-metadata:wt]
    ^-  @
    %-  ~(rep z-by:zo raw-spends)
    |=  [[nam=nname:transact sp=spend:v1:transact] acc=@]
    %+  add  acc
    (witness-words sp nam input-metadata)
  ::
  ++  count-witness-words
    |=  [raw-spends=spends:v1:transact =input-metadata:wt page-num=page-number:transact]
    ?:  (gte page-num bythos-phase.bc)
      (count-witness-words-raw [raw-spends input-metadata])
    (count-witness-words-raw [raw-spends input-metadata])
  ::
  ::  +witness-words: estimate the number of words in a witness
  ++  witness-words
    |=  [=spend:v1:transact nam=nname:transact =input-metadata:wt]
    ?-    -.spend
        %0
      ?>  ?=(%0 -.input-metadata)
      =/  signature-leaves=@
        =/  num-sigs-required=@
          =/  =sig:transact  (~(got z-by:zo p.input-metadata) nam)
          m.sig
        (map-words num-sigs-required signature-count pubkey-count)
      signature-leaves
    ::
        %1
      ?>  ?=(%1 -.input-metadata)
      =/  =witness:transact  witness.+.spend
      ?>  ?&  !=(*lock-merkle-proof:v1:transact lmp.witness)
              =(~ tim.witness)
              =(~ hax.witness)
          ==
      =/  lmp-count=@  (num-of-leaves:shape lmp.witness)
      =/  tim-count=@  (num-of-leaves:shape tim.witness)
      =/  hax-count=@  (num-of-leaves:shape hax.witness)
      =/  pkh-count=@
        =/  num-sigs-required=@
          =/  sc=spend-condition:transact  (~(got z-by:zo p.input-metadata) nam)
          %+  roll  sc
          |=  [lp=lock-primitive:transact acc=@]
          ::  TODO handle hax lock primitives size contribution. for now we will just do pkhs
          ?.  ?=(%pkh -.lp)
            acc
          (add acc m.lp)
        (map-words num-sigs-required hash-count (add pubkey-count signature-count))
      :(add lmp-count pkh-count tim-count hax-count)
    ==
  ::
  ::  +map-words:  estimate number of leaves in a map given node size and number of entries
  ::  A map (binary tree) with n entries has n + 1 null branches, independent of shape/balance.
  ::  To calculate the size of a map, we take the number of leaves contributed by each node by
  ::  multiplying the per-node-leaf count by the number of entries. We leaf contribution of the
  ::  nodes and add them to the number of null branches, each of which contributes 1 to the size.
  ::
  ::  If either key-leaves or val-leaves are variable size, their maximum theoretical size should
  ::  be provided.
  ++  map-words
    |=  $:  entries=@
            key-leaves=@
            val-leaves=@
        ==
    ^-  @
    =+  per-node-count=(add key-leaves val-leaves)
    %+  add  (mul entries per-node-count)
    (add entries 1)
  ::
  ++  set-words
    |=  $:  entries=@
            val-leaves=@
        ==
    ^-  @
    (map-words entries 0 val-leaves)
  --
++  locks
  |%
  ++  pull-inner
    |=  [nd=note-data:v1:transact nn=nname:transact pkh=(unit hash:transact)]
    ^-  (unit spend-condition:transact)
    ?~  lock-noun=(~(get z-by:zo nd) %lock)
      ?~  pkh
        ~
      :: There's no stored lock. Attempt rebuilding from name
      =/  simple-lock  [(simple-pkh-lp:v1:first-name:transact u.pkh)]~
      ?:  =((first:nname:transact (hash:lock:transact simple-lock)) -.nn)
        (some simple-lock)
      =/  coinbase-lock  (coinbase-pkh-sc:v1:first-name:t u.pkh)
      ?:  =((first:nname:transact (hash:lock:transact coinbase-lock)) -.nn)
        (some coinbase-lock)
      ~>  %slog.[2 'unsupported lock type']
      ~
    ?~  soft-lock=((soft lock-data:wt) u.lock-noun)
      ~>  %slog.[0 'lock data in note is malformed']  ~
    ?@  -.lock.u.soft-lock
      ~>  %slog.[0 'lock data in note is not a single spend condition']  ~
    (some lock.u.soft-lock)
  ++  pull
    |=  [nd=note-data:v1:transact nn=nname:transact pkh=(unit hash:transact)]
    ^-  (unit spend-condition:transact)
    ::  Protocol-fund coinbase notes (014-aletheia) wrap an unsatisfiable %pkh
    ::  lock; their spend-condition cannot be recovered from the first-name by
    ::  the normal path below, because the real 3-of-4 multisig hashes to
    ::  protocol-fund-address whose first-name (3SnB...) differs from the note's wrapped
    ::  first-name (+fund-note-firstname). Resolve them directly to the multisig
    ::  so the wallet builds an LMP revealing it and signs with the participant
    ::  keys; the kernel's +check-multisig-lock binds that revealed
    ::  spend-condition back to protocol-fund-address. See tx-engine-1.
    ?:  =(-.nn fund-note-firstname:t)
      (some fund-multisig-lock:t)
    ?~  lok=(pull-inner [nd nn pkh])
      ~
    ?:  =((first:nname:transact (hash:lock:transact u.lok)) -.nn)
      lok
    ~>  %slog.[0 'first-name does not match the pulled lock']  ~
  --
::
::  +timelock-helpers: helper functions for creating timelock-intents
::
++  timelock-helpers
  |%
  ::  +make-relative-timelock-intent: create relative timelock-intent
  ::
  ::    min-rel: minimum pages after note creation before spendable
  ::    max-rel: maximum pages after note creation when spendable
  ++  make-relative-timelock-intent
    |=  [min-rel=(unit @ud) max-rel=(unit @ud)]
    ^-  timelock-intent:transact
    `[*timelock-range:transact (new:timelock-range:transact min-rel max-rel)]
  ::
  ::  +make-absolute-timelock-intent: create absolute timelock-intent
  ::
  ::    min-abs: minimum absolute page number when spendable
  ::    max-abs: maximum absolute page number when spendable
  ++  make-absolute-timelock-intent
    |=  [min-abs=(unit @ud) max-abs=(unit @ud)]
    ^-  timelock-intent:transact
    `[(new:timelock-range:transact min-abs max-abs) *timelock-range:transact]
  ::
  ::  +make-combined-timelock-intent: create timelock-intent with both absolute and relative
  ++  make-combined-timelock-intent
    |=  $:  min-abs=(unit @ud)
            max-abs=(unit @ud)
            min-rel=(unit @ud)
            max-rel=(unit @ud)
        ==
    ^-  timelock-intent:transact
    `[(new:timelock-range:transact min-abs max-abs) (new:timelock-range:transact min-rel max-rel)]
  ::
  ::  +no-timelock: convenience function for no timelock constraint
  ++  no-timelock
    ^-  timelock-intent:transact
    *timelock-intent:transact
  --
::
++  vault
  ~%  %wvault  ..vault  ~
  |_  =state:wt
  ::
  ++  base-path  ^-  trek
    ?~  active-master.state
      ~|('base path not accessible because master not set' !!)
    /keys/[t/(to-b58:active:wt active-master.state)]
  ::
  ++  watch-path  ^-  trek
    /keys/watch
  ::
  ++  seed-path  ^-  trek
    (welp base-path /seed)
  ::
  ++  has
    |_  key-type=?(%pub %prv)
    ++  key-path  ^-  trek
      (welp base-path ~[key-type])
    ::
    ++  master
      ^-  ?
      =/  =trek  (welp key-path /m)
      (~(has of keys.state) trek)
    --
  ++  get
    |_  key-type=?(%pub %prv)
    ::
    ++  key-path  ^-  trek
      (welp base-path ~[key-type])
    ::
    ++  master-addresses
      ^-  (list [version=@ addr=@t])
      =/  subtree  (~(kids of keys.state) /keys)
      %~  tap  in
      %-  silt
      ^-  (list [version=@ addr=@t])
      %+  murn  ~(tap by kid.subtree)
      |=  [pax=trek =meta:wt]
      ^-  (unit [version=@ addr=@t])
      =/  version=(unit @)
        ?.  ?=(%coil -.meta)
          ~
        (some `@`-.p.meta)
      =/  addr=(unit @t)
        ?~  pax  ~
        =/  segment  i.pax
        ?.  ?=([%t @t] segment)
          ~
        `+.segment
      (both version addr)
    ::
    ::  Grab other master addr
    ++  master-by-addr
      |=  master-b58=@t
      ^-  coil:wt
      =/  root-path=trek  /keys/[t/master-b58]/pub/m
      =/  meta=(unit meta:wt)  (~(get of keys.state) root-path)
      ?~  meta
        ~|("Requested master addr not found" !!)
      ?>  ?=(%coil -.u.meta)
      p.u.meta
    ::
    ++  master
      ^-  coil:wt
      =/  =trek  (welp key-path /m)
      =/  =meta:wt  (~(got of keys.state) trek)
      :: check if private key matches public key
      ?>  ?=(%coil -.meta)
      =/  =coil:wt  p.meta
      ?:  ?=(%prv key-type)
        =/  keyc=keyc:s10  ~(keyc get:coil:wt coil)
        =/  public-key=@  public-key:(from-private:s10 keyc)
        ?:  =(public-key p.key:(public:active:wt active-master.state))
          coil
        ~|("private key does not match public key" !!)
      coil
    ::
    ++  sign-key
      |=  key=(unit [child-index=@ hardened=?])
      ^-  schnorr-seckey:transact
      =.  key-type  %prv
      =/  =coil:wt
        ?~  key  master
        =/  [child-index=@ hardened=?]  u.key
        =/  absolute-index=@
          ?.(hardened child-index (add child-index (bex 31)))
        (by-index absolute-index)
      =/  keyc=keyc:s10  ~(keyc get:coil:wt coil)
      (from-atom:schnorr-seckey:transact p:~(key get:coil:wt coil))
    ::
    ++  by-index
      |=  index=@ud
      ^-  coil:wt
      =/  =trek  (welp key-path /[ud/index])
      =/  =meta:wt  (~(got of keys.state) trek)
      ?>  ?=(%coil -.meta)
      p.meta
    ::
    ++  seed
      ^-  meta:wt
      (~(got of keys.state) seed-path)
    ::
    ++  watch-addrs
      ^-  (list @t)
      =+  subtree=(~(kids of keys.state) watch-path)
      %+  murn
        ~(tap by kid.subtree)
      |=  [=trek =meta:wt]
      ?:  ?=(%watch-key -.meta)
        `p.meta
      ~
    ::
    ++  watch-locks
      ^-  (list [name=@t lock=@t])
      =+  subtree=(~(kids of keys.state) watch-path)
      %+  murn
        ~(tap by kid.subtree)
      |=  [=trek =meta:wt]
      ?.  ?=(%first-name -.meta)
        ~
      %-  some
      :-  (to-b58:hash:transact name.meta)
      ?~  lock.meta
        'N/A'
      (lock:v1:display u.lock.meta)
    ::
    ++  watch-first-name-locks
      ^-  (list [name=hash:transact lock=(unit lock:transact)])
      =+  subtree=(~(kids of keys.state) watch-path)
      %+  murn
        ~(tap by kid.subtree)
      |=  [=trek =meta:wt]
      ?.  ?=(%first-name -.meta)
        ~
      %-  some
      [name.meta lock.meta]
    ::
    ::  Resolve a base58 first-name to its watched first-name entry (a multisig
    ::  lock imported via `watch multisig`). Returns ~ if not currently watched.
    ++  watch-first-name-by-b58
      |=  first-name-b58=@t
      ^-  (unit [name=hash:transact lock=(unit lock:transact)])
      =/  =trek  (welp watch-path ~[t/first-name-b58])
      =/  meta=(unit meta:wt)  (~(get of keys.state) trek)
      ?~  meta  ~
      ?.  ?=(%first-name -.u.meta)  ~
      `[name.u.meta lock.u.meta]
    ::
    ++  watch-first-names
      ^-  (list @t)
      =+  subtree=(~(kids of keys.state) watch-path)
      %+  roll
        ~(tap by kid.subtree)
      |=  [[=trek =meta:wt] acc=(list @t)]
      ?+    -.meta  acc
          %watch-key
        =+  addr=p.meta
        ?:  (gte (met 3 addr) 132)
          acc
        =+  pubkey-hash=(from-b58:hash:transact addr)
        =+  simple-name=(simple:v1:first-name:t pubkey-hash)
        =+  coinbase-name=(coinbase:v1:first-name:t pubkey-hash)
        :+  (to-b58:hash:transact simple-name)
          (to-b58:hash:transact coinbase-name)
        acc
      ::
          %first-name
        [(to-b58:hash:transact name.meta) acc]
      ==
    ::
    ++  keys
      ^-  (list [trek coil:wt])
      ?~  active-master.state
        ~
      =/  subtree
        %-  ~(kids of keys.state)
        key-path
      %+  murn  ~(tap by kid.subtree)
      |=  [pax=trek =meta:wt]
      ^-  (unit [trek coil:wt])
      ?:(?=(%coil -.meta) `[pax p.meta] ~)
    ::
    ++  coils
      ^-  (list coil:wt)
      %+  turn  keys
      |=  [=trek =coil:wt]
      coil
    --
  ::
  ++  put
    |%
    ::
    ++  seed
      |=  seed-phrase=@t
      ^-  (axal meta:wt)
      %-  ~(put of keys.state)
      [seed-path [%seed seed-phrase]]
    ::
    ++  key
      |=  [=coil:wt index=(unit @) label=(unit @t)]
      ^-  (axal meta:wt)
      =/  key-type=@tas  -.key.coil
      =/  suffix=trek
        ?@  index
          /[key-type]/m
        /[key-type]/[ud/u.index]
      =/  key-path=trek  (welp base-path suffix)
      %-  (debug "adding key at {(en-tape:trek key-path)}")
      =.  keys.state  (~(put of keys.state) key-path [%coil coil])
      ?~  label
        keys.state
      %+  ~(put of keys.state)
        (welp key-path /label)
      label/u.label
    ::
    ++  watch-addr
      |=  b58-addr=@t
      %+  ~(put of keys.state)
        (welp watch-path ~[t/b58-addr])
      [%watch-key b58-addr]
    ::
    ++  watch-first-name
      |=  [name=hash:transact lock=(unit lock:transact)]
      =/  name-b58=@t  (to-b58:hash:transact name)
      %+  ~(put of keys.state)
        (welp watch-path ~[t/name-b58])
      [%first-name name lock]
    --
  ::
  ++  get-note
    ~/  %get-note
    |=  name=nname:transact
    ^-  nnote:transact
    ?:  (~(has z-by:zo notes.balance.state) name)
      (~(got z-by:zo notes.balance.state) name)
    ~|  "note not found: ".
        "{(trip (name:v1:display name))}"
    !!
  ::
  ++  get-note-v0
    |=  name=nname:transact
    ^-  nnote:v0:transact
    ?:  (~(has z-by:zo notes.balance.state) name)
      =/  note=nnote:transact  (~(got z-by:zo notes.balance.state) name)
      ::  v0 note
      ?>  ?=(^ -.note)
      note
    ~|  "note not found: ".
        "{(trip (name:v1:display name))}"
    !!
  ::
  ::  TODO: way too slow, need a better way to do this or
  ::  remove entirely in favor of requiring note names in
  ::  the causes where necessary.
  ++  find-name-by-hash
    |=  has=hash:transact
    ^-  (unit nname:transact)
    =/  notes=(list [name=nname:transact note=nnote:transact])
      ~(tap z-by:zo notes.balance.state)
    |-
    ?~  notes  ~
    ?:  =((hash:nnote:transact note.i.notes) has)
      `name.i.notes
    $(notes t.notes)
  ::
  ++  get-note-from-hash
    |=  has=hash:transact
    ^-  nnote:transact
    =/  name=(unit nname:transact)  (find-name-by-hash has)
    ?~  name
      ~|("note with hash {<(to-b58:hash:transact has)>} not found in balance" !!)
    (get-note u.name)
  ::
  ::
  ::  +derive-child: derives the i-th hardened/unhardened child key(s)
  ::
  ::    derives the i-th child from the master key. for hardened keys,
  ::    (bex 31) should be already added to `i`.
  ::
  ::    returns the ancestry-bearing core and stored coils with the same material version.
  ++  derive-child
    |=  i=@u
    ^-  [child-core=_(from-private:s10 *keyc:s10) derived-keys=(set coil:wt)]
    ?:  (gte i (bex 32))
      ~|("Child index {<i>} out of range. Child indices are capped to values between [0, 2^32)" !!)
    ?~  active-master.state
      ~|("No master keys available for derivation" !!)
    =/  hardened  (gte i (bex 31))
    ::
    ::  Grab the prv master key if it exists (cold wallet)
    ::  otherwise grab the pub master key (hot wallet).
    =/  parent=coil:wt
      ?:  ~(master has %prv)
        ~(master get %prv)
      ~(master get %pub)
    =/  keyc=keyc:s10  ~(keyc get:coil:wt parent)
    ?>  |(!hardened ?=(%prv -.key.parent))
    =/  child-core
      ?:  ?=(%prv -.key.parent)
        (derive:s10 keyc %prv i)
      (derive:s10 keyc %pub i)
    =/  coils=(list coil:wt)
    ?:  hardened
      ::
      =>  child-core
      ?:  =(%1 +..)
        :~  [%1 [%prv private-key] `@ux`chain-code]
            [%1 [%pub public-key] `@ux`chain-code]
        ==
      :~  [%0 [%prv private-key] `@ux`chain-code]
          [%0 [%pub public-key] `@ux`chain-code]
      ==
    ::
    ::  if unhardened, we just assert that they are within the valid range
    ?:  (gte i (bex 31))
      ~|("Unhardened child index {<i>} out of range. Indices are capped to values between [0, 2^31)" !!)
    ?-    -.key.parent
     ::  if the parent is a private key, we can derive the unhardened prv and pub child
        %prv
      =>  [child-core version=ver.keyc]
      ?:  =(%1 version)
        :~  [%1 [%prv private-key] `@ux`chain-code]
            [%1 [%pub public-key] `@ux`chain-code]
        ==
      :~  [%0 [%prv private-key] `@ux`chain-code]
          [%0 [%pub public-key] `@ux`chain-code]
      ==
    ::
     ::  if the parent is a public key, we can only derive the unhardened pub child
        %pub
      =>  [child-core version=ver.keyc]
      ?:  =(%1 version)
        ~[[%1 [%pub public-key] `@ux`chain-code]]
      ~[[%0 [%pub public-key] `@ux`chain-code]]
    ==
    =/  child-coil=coil:wt  (snag 0 coils)
    ?>  (levy coils |=(=coil:wt =(-.coil -.child-coil)))
    ::  Reconstruct ancestry without changing the stored child material version.
    [child-core(ver -.child-coil) (silt coils)]
  -- ::vault
  ::
  ++  display
    ~%  %wdisp  ..display  ~
    |%
    ++  common
      |%
        ++  format-ui
          |=  @
          ^-  @t
          (rsh [3 2] (scot %ui +<))
        ::  render a nick amount in nocks (whole nocks + remainder nicks),
        ::  on cords only -- 1 nock = 2^16 nicks.
        ++  format-nocks
          |=  nicks=@
          ^-  @t
          =/  d  (dvr nicks 65.536)
          %+  rap  3
          :~  (format-ui p.d)
              ' nocks '
              (format-ui q.d)
              ' nicks'
          ==
        ++  format-ux
          |=  @ux
          ^-  @t
          %-  crip
          (z-co:co +<)
        ::
        ++  poke
          |=  =cause:wt
          ^-  effect:wt
          =/  nodes=markdown:m
          %-  need
          %-  de:md
          %-  crip
          """
          ## poke
          {<cause>}
          """
          (make-markdown-effect nodes)
      --  ::  +common
    ++  v0
      |%
      ::
      ++  transaction
        |=  [name=@t p=inputs:v0:transact]
        ^-  @t
        =/  inputs  `(list [nname:transact input:v0:transact])`~(tap z-by:zo p)
        =/  by-addrs
          %+  roll  inputs
          |=  [[name=nname:transact input=input:v0:transact] acc=_`(z-map:zo sig:transact coins:transact)`~]
          =/  seeds  ~(tap z-in:zo seeds:spend:input)
          %+  roll  seeds
          |=  [seed=seed:transact acc=_acc]
          =/  lock  recipient:seed
          =/  cur  (~(gut z-by:zo acc) lock 0)
          =/  gift  gift:seed
          =/  new-bal  (add cur gift)
          (~(put z-by:zo acc) lock new-bal)
        %+  roll  ~(tap z-by:zo by-addrs)
        =/  acc=@t
          %-  crip
          """
          ## Transaction
          Name: {(trip name)}
          Outputs:
          """
        |=  [[recipient=sig:transact amt=coins:transact] acc=_acc]
        =/  r58  (to-b58:sig:transact recipient)
        =/  amtdiv  (dvr amt 65.536)
        %^  cat  3
          ;:  (cury cat 3)
            acc
            '\0a\0a- Assets: '
            (rsh [3 2] (scot %ui amt))
            '\0a  - Nocks: '
            (rsh [3 2] (scot %ui p.amtdiv))
            '\0a  - Nicks: '
            (rsh [3 2] (scot %ui q.amtdiv))
            '\0a- Required Signatures: '
            (rsh [3 2] (scot %ui m.recipient))
            '\0a- Signers: '
          ==
        %-  crip
        %+  join  ' '
        (serialize-lock recipient)
      ::
      ++  note-md
        |=  =nnote:transact
        ^-  markdown:m
        %-  need
        %-  de:md
        (note nnote)
      ::
      ++  note
          |=  note=nnote:transact
          ^-  @t
          ?>  ?=(^ -.note)
          ^-  cord
          ;:  (cury cat 3)
           ;:  (cury cat 3)
              '''

              ---

              ## Details

              '''
              '- Name: '
              =+  (to-b58:nname:transact name.note)
              :((cury cat 3) '[' first ' ' last ']')
              '\0a- Version: '
              (format-ui:common 0)
              '\0a- Assets: '
              (format-ui:common assets.note)
              '\0a- Block Height: '
              (format-ui:common origin-page.note)
              '\0a- Source: '
              (to-b58:hash:transact p.source.note)
              '\0a## Lock'
              '\0a  - Required Signatures: '
              (format-ui:common m.sig.note)
              '\0a  - Signers: '
            ==
          ::
            %+  roll  (serialize-lock sig.note)
            |=  [lock=@t acc=@t]
            ;:  (cury cat 3)
                acc
                '\0a        - '
                lock
            ==
          ::
            '\0a---'
          ==
      ::
      ++  serialize-lock
        |=  =sig:transact
        ^-  (list @t)
        ~+
        pks:(to-b58:sig:transact sig)
      ::
      --  ::  +v0
    ++  v1
      ~%  %wdisp-v1  ..v1  ~
      |%
      ++  name
        |=  name=nname:transact
        ^-  @t
        =+  (to-b58:nname:transact name)
        :((cury cat 3) '[' first ' ' last ']')
      ::
      ++  lock
        ~/  %disp-lock
        |=  lk=lock:transact
        ^-  @t
        =/  cond=(unit spend-condition:transact)
          ((soft spend-condition:transact) lk)
        ?~  cond
          'Lock data not displayable'
        (spend-condition u.cond)
      ::
      ++  lock-primitive
        |=  prim=lock-primitive:transact
        ^-  cord
        ?-    -.prim
            %pkh
          =/  participants=(list hash:transact)  ~(tap z-in:zo h.prim)
          %^  cat  3
            '\0a  - PKH Lock (m-of-n)'
          (render-lock-signers m.prim participants)
        ::
            %hax
          =/  hashes=(list hash:transact)  ~(tap z-in:zo +.prim)
          ;:  (cury cat 3)
              '\0a  - Hash Lock'
              '\0a    - Preimage Hashes:'
              %+  roll  hashes
              |=  [h=hash:transact hash-lines=@t]
              ;:  (cury cat 3)
                  hash-lines
                  '\0a      - '
                  (to-b58:hash:transact h)
              ==
          ==
        ::
            %tim
          =/  rel-min=@t
            %^  cat  3
              '\0a      - Min Relative Height: '
            ?~  min.rel.prim  'N/A'
            (format-ui:common u.min.rel.prim)
          =/  rel-max=@t
            %^  cat  3
              '\0a      - Max Relative Height: '
            ?~  max.rel.prim  'N/A'
            (format-ui:common u.max.rel.prim)
          =/  abs-min=@t
            %^  cat  3
              '\0a      - Min Absolute Height: '
            ?~  min.abs.prim  'N/A'
            (format-ui:common u.min.abs.prim)
          =/  abs-max=@t
            %^  cat  3
              '\0a      - Max Absolute Height: '
            ?~  max.abs.prim  'N/A'
            (format-ui:common u.max.abs.prim)
          ;:  (cury cat 3)
              '\0a    - Time Lock'
              rel-min
              rel-max
              abs-min
              abs-max
          ==
        ::
            %brn
          '\0a  - Unspendable (burn) condition'
        ==
      ::
      ++  spend-condition
        ~/  %disp-sc
        |=  cond=spend-condition:transact
        ^-  @t
        %+  roll  cond
        |=  [lp=lock-primitive:transact lines=@t]
        ;:  (cury cat 3)
            lines
            (lock-primitive lp)
        ==
      ::
      ++  lock-data
        ~/  %disp-lockdata
        |=  data=note-data:v1:transact
        ^-  @t
        ?~  lock-data=(~(get z-by:zo data) %lock)
          ~>  %slog.[2 'lock data in note is missing']  'N/A'
        ?~  soft-lock=((soft lock-data:wt) u.lock-data)
          ~>  %slog.[2 'lock data in note is malformed']  'N/A'
        (lock lock.u.soft-lock)
      ::
      ++  bool-text
        |=  flag=?
        ^-  @t
        ?:  flag  'yes'  'no'
      ::
      ++  render-lock-signers
        |=  [required=@ participants=(list hash:transact)]
        ^-  @t
        =/  signer-text=@t
          %+  roll  participants
          |=  [hash=hash:transact acc=@t]
          ;:  (cury cat 3)
              acc
              '\0a            - '
              (to-b58:hash:transact hash)
          ==
        ;:  (cury cat 3)
            '\0a        - Required Signatures: '
            (format-ui:common required)
            '\0a        - Signers:'
            signer-text
        ==
      ::
      ++  lock-metadata
        |=  data=lock-metadata:wt
        ^-  @t
        =?  data  ?=(^ -.data)
          [%1 %lock data]
        ?>  ?=(@ -.data)
        ?-    -.+.data
            %lock
          =/  cond=(unit spend-condition:transact)
            ((soft spend-condition:transact) lock.data)
          ?~  cond
            '\0a  - Lock data not displayable'
          ;:  (cury cat 3)
            '\0a  - Lock data included in note: '
            (bool-text include-data.data)
            (spend-condition u.cond)
          ==
        ::
            %lock-root
          ;:  (cury cat 3)
            '\0a  - Lock data included in note: '
            (bool-text %.n)
            '\0a  - Assets should go to lock script root: '
            (to-b58:hash:transact root.data)
          ==
        ::
            %bridge-deposit
          ;:  (cury cat 3)
            '\0a  - Lock data included in note: '
            (bool-text %.n)
            '\0a  - Bridge Deposit: '
            '\0a          - Assets should go to lock script root (this should be bridge operator lock root): '
            (to-b58:hash:transact root.data)
            '\0a          - EVM recipient address (tokens should mint to this address): '
            (format-ux:common evm-addr.data)
          ==
        ::
            %bridge-withdrawal
          ;:  (cury cat 3)
            '\0a  - Lock data included in note: '
            (bool-text %.n)
            '\0a  - Bridge Withdrawal: '
            '\0a          - Assets should go to lock script root: '
            (to-b58:hash:transact root.data)
            '\0a          - Base batch end: '
            (format-ui:common base-batch-end.data)
          ==
        ==
    ::
      ++  note-from-balance
        |=  note=nnote-1:v1:transact
        (^note note (lock-data note-data.note) %.n)
    ::
      ++  note-from-output
        ~/  %disp-nfo
        |=  [note=nnote-1:v1:transact metadata=lock-metadata:wt]
        (^note note (lock-metadata metadata) %.y)
    ::
      ++  note-from-input
        ~/  %disp-nfi
        |=  $:  note=nnote-1:v1:transact
                sc=spend-condition:transact
            ==
        =/  lock-info=@t  (spend-condition sc)
        (^note note lock-info %.n)
    ::
      ::
      ::  +note: display note. Sometimes lock data is not included in note, it can be passed in
      ::    separately in the output-lock-map which is accumulated in the tx-builder.
      ++  note
        ~/  %disp-note
        |=  $:  note=nnote-1:v1:transact
                lock-info=@t
                output=?
            ==
        ^-  @t
        ;:  (cury cat 3)
           '''

           ## Note Information

           '''
           '- Name: '
           (name name.note)
           '\0a- Version: '
           (format-ui:common 1)
           '\0a- Assets: '
           (format-nocks:common assets.note)
           '\0a- Block Height: '
           ?:  output
             'N/A (output note has not been submitted yet)'
           (format-ui:common origin-page.note)
           '\0a- Lock Information: '
           lock-info
         ==
    ::
      ++  witness-data
        ~/  %disp-wd
        |=  wd=witness-data:wt
        ^-  @t
        =;  signers=(set @t)
          =/  signers-text=@t
            %+  roll  ~(tap in signers)
            |=  [signer=@t text=@t]
            ;:  (cury cat 3)
                text
                '\0a        - '
                signer
            ==
          ;:  (cury cat 3)
              '\0a  - Number of Signers on Every Input: '
              (format-ui:common ~(wyt in signers))
              '\0a  - Signers on Every Input: '
              signers-text
          ==
        ?-    -.wd
            %0
          =/  each=(list (z-set:zo schnorr-pubkey:transact))
            (turn ~(val z-by:zo p.wd) |=(sg=signature:transact ~(key z-by:zo sg)))
          ?~  each  ~
          =/  keys=(z-set:zo schnorr-pubkey:transact)
            %+  roll  t.each
            |=  [cur=(z-set:zo schnorr-pubkey:transact) acc=_i.each]
            (~(int z-in:zo acc) cur)
          (silt (turn ~(tap z-in:zo keys) to-b58:schnorr-pubkey:transact))
        ::
            %1
          =/  each=(list (z-set:zo hash:transact))
            (turn ~(val z-by:zo p.wd) |=(wit=witness:transact ~(key z-by:zo pkh.wit)))
          ?~  each  ~
          =/  keys=(z-set:zo hash:transact)
            %+  roll  t.each
            |=  [cur=(z-set:zo hash:transact) acc=_i.each]
            (~(int z-in:zo acc) cur)
          (silt (turn ~(tap z-in:zo keys) to-b58:hash:transact))
        ==
      ::
      ++  timelock-range
        |=  [label=@t range=timelock-range:transact]
        ^-  @t
        =/  min-text=@t
            ?~  min.range  'N/A'
            (format-ui:common u.min.range)
        =/  max-text=@t
            ?~  max.range  'N/A'
            (format-ui:common u.max.range)
        ;:  (cury cat 3)
            label
            ' min: '
            min-text  ', max: '  max-text
        ==
    ::
    ::  show-tx should require sync now
      ++  transaction
        ~/  %disp-tx
        |=  $:  name=@t
                outs=(list nnote-1:v1:transact)
                fees=@
                metadata=metadata:wt
                get-note=$-(nname:transact nnote:transact)
                wd=(unit witness-data:wt)
            ==
        ^-  @t
        ::  Build the markdown report entirely on cords (cat/rap, bloq 3) with no
        ::  {} interpolation and no +trip. Interpolating the large input/output
        ::  note cords with {} dominated create-tx time (~22s at 100 inputs);
        ::  cord concatenation is linear.
        =/  input-notes=@t
          ?:  ?=(%0 -.inputs.metadata)
            %+  rap  3
            %+  turn
              ~(tap z-in:zo ~(key z-by:zo p.inputs.metadata))
            |=  =nname:transact
            ::  Tolerate inputs missing from the synced balance (already spent,
            ::  or not owned by this wallet) instead of bailing the whole
            ::  display -- show a placeholder line so `show-tx`/`send-tx` still
            ::  render a confirmed or partially-spent tx.
            =/  m-note=(unit nnote:transact)  (mole |.((get-note nname)))
            ?~  m-note
              %+  rap  3
              :~  '\0a- '  (name:v1:display nname)
                  ': [UNVERIFIED] input note not in synced balance (amount and parent hash not checked)'
              ==
            =/  note=nnote:transact  u.m-note
            ?@  -.note
              ~|  %expected-v0-note-but-got-v1-note  !!
            (cat 3 '\0a' (note:v0 note))
          %+  rap  3
          %+  turn
            ~(tap z-by:zo p.inputs.metadata)
          |=  [name=nname:transact sc=spend-condition:transact]
          =/  m-note=(unit nnote:transact)  (mole |.((get-note name)))
          ?~  m-note
            %+  rap  3
            :~  '\0a- '  (name:v1:display name)
                ': [UNVERIFIED] input note not in synced balance (amount and parent hash not checked)'
            ==
          =/  out-note=nnote:transact  u.m-note
          ?^  -.out-note
            ~|  %expected-v1-note-but-got-v0-note  !!
          (cat 3 '\0a' (note-from-input out-note sc))
        =/  output-notes=@t
          %+  rap  3
          %+  turn  outs
          |=  out-note=nnote-1:v1:transact
          =/  out-metadata  (~(got z-by:zo outputs.metadata) -.name.out-note)
          (cat 3 '\0a' (note-from-output out-note out-metadata))
        %+  rap  3
        :~  '\0a### Transaction Information\0a- Name: '
            name
            '\0a- Fee: '
            (format-nocks:common fees)
            '\0a\0a### Input Notes\0a'
            input-notes
            '\0a\0a### Output Notes\0a'
            output-notes
            '\0a\0a### Witness Data\0a'
            ?~(wd 'N/A' (witness-data u.wd))
            '\0a---\0a\0a'
        ==
      --  ::  +v1
    --  ::  +display
  ::
  ++  show
      |=  [=state:wt =path]
      ^-  [(list effect:wt) state:wt]
      |^
      ?+    path  !!
          [%balance ~]
        :-  ~[[%exit 0] (display-balance balance.state)]
        state
      ::
      ==
      ++  display-balance
        |=  =balance:wt
        ^-  effect:wt
        =/  notes=(list nnote:transact)
          ~(val z-by:zo notes.balance)
        ::  shows the sum of assets included in balance, making sure to exclude watch-only pubkeys
        =/  owned-names=(set hash:transact)
          %-  silt
          %+  roll
            ~(coils ~(get vault state) %pub)
          |=  [=coil:wt first-names=(list hash:transact)]
          ^-  (list hash:transact)
          :*  (simple-first-name:coil:wt coil)
              (coinbase-first-name:coil:wt coil)
              first-names
          ==
        =/  [total-notes=@ total-nicks=coins:transact]
          %+  roll
            ::  all notes owned by keys in wallet, excluding watch-only pubkeys
            %+  skim  notes
            |=  note=nnote:transact
            %-  ~(has in owned-names)
            ~(first-name get:nnote:transact note)
          |=  [note=nnote:transact [len=@ acc=coins:transact]]
          :-  +(len)
          (add acc assets.note)
        =/  nodes=markdown:m
          =+  block-b58=(to-b58:hash:transact block-id.balance.state)
          %-  need
          %-  de:md
          %-  crip
          """
          ## Wallet Balance
          Wallet balance from block {(trip block-b58)} at height {<height.balance.state>}
          - Wallet Version: {<-.state>}
          - Number of Notes: {(trip (format-ui:common:display total-notes))}
          - Balance: {(trip (format-nocks:common:display total-nicks))}
          - Balance (raw): {(trip (format-ui:common:display total-nicks))} nicks
          """
        (make-markdown-effect nodes)
      ::
      ::++  display-state
      ::  ^-  (list effect:wt)
      ::  =/  nodes=markdown:m
      ::  %-  need
      ::  %-  de:md
      ::  %-  crip
      ::  """
      ::  ## Wallet State
      ::  - Wallet Version: -.state
      ::  - Last Block: {<block-id.balance.state>}
      ::  - Height: {<height.balance.state>}
      ::  """
      ::  ~[(make-markdown-effect nodes)]
      --
  ::
  ++  ui-to-tape
      |=  @
      ^-  tape
      %-  trip
      (rsh [3 2] (scot %ui +<))
  ::
  ++  ux-to-tape
      |=  @
      ^-  tape
      %-  trip
      (rsh [3 2] (scot %ux +<))
  --
