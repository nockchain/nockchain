::  /ker/wallet/wallet: nockchain wallet
/=  bip39  /common/bip39
/=  m  /common/markdown/types
/=  md  /common/markdown/markdown
/=  transact  /common/tx-engine
/=  z   /common/zeke
/=  zo  /common/zoon
/=  hz  /common/h-zoon
/=  dumb  /apps/dumbnet/lib/types
/=  bridge  /apps/bridge/types
/=  *   /common/zose
/=  *  /common/wrapper
/=  wallet-types  /apps/wallet/lib/types
/=  wutils  /apps/wallet/lib/utils
/=  tx-builder  /apps/wallet/lib/tx-builder
/=  s10  /apps/wallet/lib/s10
=>
=|  bug=_&
|%
::
++  moat  (keep state:wallet-types)
--
::
%-  (moat &)
^-  fort:moat
|_  =state:wallet-types
+*  utils  ~(. wutils bug bc.state)
    v  ~(. vault:utils state)
    debug  debug:utils
    warn  warn:utils
    wt  ~(. wallet-types bc.state)
    t  ~(. transact bc.state)
::
++  load
  |=  old=versioned-state:wt
  ^-  state:wt
  |^
  |-
  ?:  ?=(%8 -.old)
    old
  ~>  %slog.[0 'load: State upgrade required']
  ?-  -.old
    %0  $(old state-0-1)
    %1  $(old state-1-2)
    %2  $(old state-2-3)
    %3  $(old state-3-4)
    %4  $(old state-4-5)
    %5  $(old state-5-6)
    %6  $(old state-6-7)
    %7  $(old state-7-8)
  ==
  ::
  ++  state-0-1
    ^-  state-1:wt
    ?>  ?=(%0 -.old)
    ~>  %slog.[0 'upgrade version 0 to 1']
    :*  %1
        balance.old
        active-master.old
        keys.old
        last-block.old
        peek-requests.old
        active-transaction.old
        active-input.old
        active-seed.old
        transaction-tree.old
        pending-commands.old
    ==
  ::
  ++  state-1-2
    ^-  state-2:wt
    ?>  ?=(%1 -.old)
    ~>  %slog.[0 'upgrade version 1 to 2']
    :*  %2
        balance=*balance-v2:wt
        active-master.old
        keys.old
        last-block.old
        peek-requests.old
        active-transaction.old
        active-input.old
        active-seed.old
        transaction-tree.old
        pending-commands.old
    ==
  ::
  ++  state-2-3
    ^-  state-3:wt
    ?>  ?=(%2 -.old)
    ~>  %slog.[0 'upgrade version 2 to 3']
    =/  new-keys=keys-v3:wt
      %+  roll  ~(tap of keys.old)
      |=  [[=trek m=meta-v2:wt] new=keys-v3:wt]
      %-  ~(put of new)
      :-  trek
      ^-  meta-v3:wt
      ?.  ?=(%coil -.m)
        m
      [%coil [%0 +.m]]
    =/  new-master=active-v3:wt
      ?~  active-master.old  ~
      `[%0 +.u.active-master.old]
    :*  %3
        balance.old
        new-master
        new-keys
        last-block.old
        peek-requests.old
        active-transaction.old
        active-input.old
        active-seed.old
        transaction-tree.old
        pending-commands.old
    ==
  ::
  ++  state-3-4
    ^-  state-4:wt
    ?>  ?=(%3 -.old)
    ~>  %slog.[0 'upgrade version 3 to 4']
    :*  %4
        balance.old
        :: delete active master
        active-master.old
        keys.old
    ==
  ::
  ++  state-4-5
    ^-  state-5:wt
    ?>  ?=(%4 -.old)
    ~>  %slog.[0 'upgrade version 4 to 5']
    :*  %5
        balance.old
        active-master.old
        keys.old
        *blockchain-constants:transact
    ==
  ::
  ++  state-5-6
    ^-  state-6:wt
    ?>  ?=(%5 -.old)
    ~>  %slog.[0 'upgrade version 5 to 6']
    :*  %6
        balance.old
        active-master.old
        keys.old
        *blockchain-constants-v1-pre-asert:wt
    ==
  ::
  ++  state-6-7
    ^-  state-7:wt
    ?>  ?=(%6 -.old)
    ~>  %slog.[0 'upgrade version 6 to 7']
    :*  %7
        balance.old
        active-master.old
        keys.old
        *blockchain-constants-v1-phase-1:wt
    ==
  ::
  ++  state-7-8
    ^-  state-8:wt
    ?>  ?=(%7 -.old)
    ~>  %slog.[0 'upgrade version 7 to 8']
    :*  %8
        balance.old
        active-master.old
        keys.old
        *blockchain-constants:transact
    ==
  --
::
++  peek
  |=  arg=path
  ^-  (unit (unit *))
  %-  (debug "peek: {<arg>}")
  =/  =(pole)  arg
  ?+  pole  ~
      [%fakenet ~]
    ``!=(bc.state *blockchain-constants:transact)
    ::
      [%balance ~]
    ``balance.state
    ::
      [%blockchain-constants ~]
    ``bc.state
    ::
      [%fund-spend-policy height=@ta ~]
    =/  maybe-height  (rush height.pole dim:ag)
    ?~  maybe-height  ~
    =/  candidate-height=@ud  u.maybe-height
    ``[candidate-height protocol-fund-address:t fund-note-firstname:t (fund-minimum-at:t candidate-height)]
    ::
      [%state ~]
    ``state
    ::
    ::  returns a list of tracked first names
      [%tracked-names ~]
    :+  ~
      ~
    =/  signing-names=(list @t)
      %+  roll
        ~(coils get:v %pub)
      |=  [=coil:wt names=(list @t)]
      ::  exclude names for v0 keys because those are handled through tracked pubkeys
      ?:  ?=(%0 -.coil)
        names
      :+  (to-b58:hash:transact (simple-first-name:coil:wt coil))
        (to-b58:hash:transact (coinbase-first-name:coil:wt coil))
      names
    %~  tap  in
    %-  silt
    (weld signing-names watch-first-names:get:v)
    ::
    ::  returns a list of pubkeys
      [%tracked-pubkeys ~]
    :+  ~
      ~
    =;  signing-keys=(list @t)
      %+  weld  signing-keys
      %+  murn  watch-addrs:get:v
      |=  addr=@t
      ?:  (lth (met 3 addr) 132)
        ~
      `addr
    %+  murn
      ~(coils get:v %pub)
    |=  =coil:wt
    ?:  ?=(%1 -.coil)
      ~
    `~(address to-b58:coil:wt coil)
    ::
    ::  returns local v1 signer pubkey hashes
      [%signing-keys ~]
    :+  ~
      ~
    %+  murn
      ~(coils get:v %pub)
    |=  =coil:wt
    ?.  ?=(%1 -.coil)
      ~
    =/  signer-pkh=hash:transact
      %-  hash:schnorr-pubkey:transact
      (from-ser:schnorr-pubkey:transact p.key.coil)
    `signer-pkh
    ::
    ::  returns tracked first-name lock cache entries in machine-readable form
      [%tracked-locks ~]
    :+  ~
      ~
    watch-first-name-locks:get:v
    ::
    ::  returns the master signer key hash for the current master key
      [%master-signing-key ~]
    :+  ~
      ~
    =/  sk=schnorr-seckey:transact
      (sign-key:get:v ~)
    =/  signer-pkh=hash:transact
      %-  hash:schnorr-pubkey:transact
      %-  from-sk:schnorr-pubkey:transact
      (to-atom:schnorr-seckey:transact sk)
    signer-pkh
    ::
    ::  returns the master signer pubkey for the current master key
      [%master-signing-pubkey ~]
    :+  ~
      ~
    =/  sk=schnorr-seckey:transact
      (sign-key:get:v ~)
    %-  from-sk:schnorr-pubkey:transact
    (to-atom:schnorr-seckey:transact sk)
    ::
    ::  returns local signing entries under the active master key
    ::  [(unit child-index) hardened (unit absolute-index) version signer-pubkey address-b58]
      [%active-signers ~]
    :+  ~
      ~
    %+  murn
      ~(keys get:v %prv)
    |=  [pax=trek coil=coil:wt]
    ^-  (unit active-signer-info:wt)
    ?~  pax
      ~
    =/  version=@  -.coil
    =/  keyc=keyc:s10  ~(keyc get:coil:wt coil)
    =/  public-key=@
      public-key:(from-private:s10 keyc)
    =/  public-coil=coil:wt
      ?+    version  ~|('unsupported protocol version' !!)
          %0  [%0 [%pub public-key] cc.coil]
          %1  [%1 [%pub public-key] cc.coil]
      ==
    =/  pubkey=schnorr-pubkey:transact
      (from-ser:schnorr-pubkey:transact public-key)
    =/  address-b58=@t
      ~(address to-b58:coil:wt public-coil)
    =/  relative-path=@t
      (crip (en-tape:trek pax))
    ?:  =(relative-path '/m')
      %-  some
      :*  ~
          %.n
          ~
          version
          pubkey
          address-b58
      ==
    =/  abs-index=@ud
      (slav %ud (crip (slag 1 (trip relative-path))))
    =/  hardened=?
      (gte abs-index (bex 31))
    =/  child-index=@ud
      ?:(hardened (sub abs-index (bex 31)) abs-index)
    %-  some
    :*  (some child-index)
        hardened
        (some abs-index)
        version
        pubkey
        address-b58
    ==
  ==
::
++  poke
  |=  =ovum:moat
  |^
  ^-  [(list effect:wt) state:wt]
  =/  cause=(unit cause:wt)
    %-  (soft cause:wt)
    cause.input.ovum
  =/  failure=effect:wt  [%markdown '## Poke failed']
  ?~  cause
    %-  (warn "input does not have a proper cause: {<cause.input.ovum>}")
    [~[failure] state]
  =/  =cause:wt  u.cause
  ::%-  (debug "cause: {<-.cause>}")
  =/  wir=(pole)  wire.ovum
  ?+    wir  ~|("unsupported wire: {<wire.ovum>}" !!)
      [%poke %grpc ver=@ pid=@ tag=@tas ~]
    ::
    ::  at the time of writing, there is only one poke that emits a %grpc
    ::  therefore, it is unnecessary at this point to manage pending requests.
    =^  effs  state
      (do-grpc-bind cause tag.wir)
    [effs state]
  ::
      [%poke ?(%one-punch %sys %wallet %file) ver=@ *]
    ?+    -.cause  ~|("unsupported cause: {<-.cause>}" !!)
        %show                  (show:utils state path.cause)
        %keygen                (do-keygen cause)
        %derive-child          (do-derive-child cause)
        %recover-child         (do-recover-child cause)
        %list-notes            (do-list-notes cause)
        %list-notes-by-address  (do-list-notes-by-address cause)
        %list-notes-by-address-csv  (do-list-notes-by-address-csv cause)
        %list-notes-by-multisig-csv  (do-list-notes-by-multisig-csv cause)
        %show-balance-multisig  (do-show-balance-multisig cause)
        %create-tx             (do-create-tx cause)
        %create-tx-batch       (do-create-tx-batch cause)
        %sign-multisig-tx      (do-sign-multisig-tx cause)
        %update-balance-grpc   (do-update-balance-grpc cause)
        %sign-message          (do-sign-message cause)
        %verify-message        (do-verify-message cause)
        %sign-hash             (do-sign-hash cause)
        %verify-hash           (do-verify-hash cause)
        %import-keys           (do-import-keys cause)
        %import-extended       (do-import-extended cause)
        %import-extended-checked  (do-import-extended-checked cause)
        %watch-address         (do-watch-address cause)
        ::%watch-first-name      (do-watch-first-name cause)
        %watch-address-multisig  (do-watch-address-multisig cause)
        %export-keys           (do-export-keys cause)
        %export-master-pubkey  (do-export-master-pubkey cause)
        %import-master-pubkey  (do-import-master-pubkey cause)
        %import-seed-phrase    (do-import-seed-phrase cause)
        %send-tx               (do-send-tx cause)
        %show-tx                (do-show-tx cause)
        %list-active-addresses  (do-list-active-addresses cause)
        %show-key-tree          (do-show-key-tree cause)
        %show-seed-phrase       (do-show-seed-phrase cause)
        %show-master-zpub    (do-show-master-zpub cause)
        %show-master-zprv  (do-show-master-zprv cause)
        %show-master-prv  (do-show-master-prv cause)
        %list-master-addresses  (do-list-master-addresses cause)
        %set-active-master-address  (do-set-active-master-address cause)
        %fakenet               [[%exit 0]~ state(bc constants.cause)]
    ::
        %file
      ?-    +<.cause
          %write
        [[%exit 0]~ state]
      ::
          %batch-write
        [[%exit 0]~ state]
      ::
          %read
        ?^  contents.cause
          ~&  "success"
          ::  file read response with contents
          [[%exit 0]~ state]
        ::  file read error
        [[%exit 1]~ state]
      ==
    ==
  ==
  ::
  ++  do-grpc-bind
    |=  [=cause:wt typ=@tas]
    %-  (debug "grpc-bind")
    ?>  ?=(%grpc-bind -.cause)
    ?+    typ  !!
        %balance
      (do-update-balance-grpc [%update-balance-grpc result.cause])
    ==
  ::
  ++  do-update-balance-grpc
    |=  =cause:wt
    ?>  ?=(%update-balance-grpc -.cause)
    %-  (debug "update-balance-grpc")
    %-  (debug "last balance size: {<(lent ~(tap z-by:zo notes.balance.state))>}")
    =/  softed=(unit (unit (unit balance:wt)))
      %-  (soft (unit (unit balance:wt)))
      balance.cause
    ?~  softed
      %-  (debug "do-update-balance-grpc: %balance: could not soft result")
      [~ state]
    =/  balance-result=(unit (unit _balance.state))  u.softed
    ?~  balance-result
      %-  (warn "%update-balance did not return a result: bad path")
      [~ state]
    ?~  u.balance-result
      %-  (warn "%update-balance did not return a result: nothing")
      [~ state]
    =/  update=balance:wt  u.u.balance-result
    =?  balance.state  (gte height.update height.balance.state)
      ?:  ?&  =(height.update height.balance.state)
              =(block-id.balance.state block-id.update)
          ==
          ~>  %slog.[0 'Received balance update from same block, adding update to current balance']
          ::  If it is duplicate balance update for the same address, union should have no impact
          update(notes (~(uni z-by:zo notes.balance.state) notes.update))
      ~>  %slog.[0 'Received balance update for new heaviest block, overwriting balance with update']
      update
    %-  (debug "balance state updated!")
    [~ state]
  ::
  ++  do-import-keys
    |=  =cause:wt
    ?>  ?=(%import-keys -.cause)
    =/  new-keys=_keys.state
      %+  roll  keys.cause
      |=  [[=trek raw-meta=*] acc=_keys.state]
      =/  converted-meta=meta:wt
        ;;  meta:wt
        ?.  ?=(%coil -.raw-meta)
          ::  non-coil meta (label, seed, watch-key) - unchanged
          raw-meta
        ::  it's a coil, check if it's already versioned
        ::  meta-v3 coil: [%coil [%0|%1 coil-data]]
        ::  meta-{v0,v1,v2} coil: [%coil coil-data]
        ::  we can check if +.raw-meta is itself a cell with %0 or %1 head
        =/  inner  +.raw-meta
        ?:  ?&  ?=(^ inner)
                ?|  ?=(%0 -.inner)
                    ?=(%1 -.inner)
                ==
            ==
          ::  already meta-v3 format
          raw-meta
        ::  old meta-v0 format, convert to meta-v3
        ::  inner is coil-data [=key =cc], wrap as [%0 coil-data]
        [%coil [%0 inner]]
      (~(put of acc) trek converted-meta)
    =/  master-key=coil:wt
      %-  head
      %+  murn  ~(tap of new-keys)
      |=  [t=trek m=meta:wt]
      ^-  (unit coil:wt)
      ?:  ?&
            ?=(%coil -.m)
            =((slag 2 t) /pub/m)
          ==
        `p.m
      ~
    =/  key-list=(list tape)
      %+  murn  ~(tap of new-keys)
      |=  [t=trek m=meta:wt]
      ^-  (unit tape)
      ?.  ?&  ?=(%coil -.m)
              (gte (lent t) 4)
          ==
        ~
      =/  =coil:wt  p.m
      =/  version=@  -.coil
      =/  parent=@t  (slav %t (snag 1 (pout t)))
      =/  key-or-address-b58=tape
        ?:  ?=(%prv -.key.coil)
          """
          - Type: Private
          - Private Key: {(trip ~(key to-b58:coil:wt coil))}
          """
        """
        - Type: Public
        - Address: {(trip ~(address to-b58:coil:wt coil))}
        """
      =/  info=tape
        =+  index-display=(snag 3 (pout t))
        ?:  =('m' index-display)
          "- Derivation Info: Master Key"
        =/  index=@  (slav %ud index-display)
        =?  index-display  (gte index (bex 31))
          =+  hardened-index=(mod index (bex 31))
          (cat 3 (scot %ud hardened-index) ' (hardened)')
        """
        - Derivation Info: Child Key
          - Index: {(trip index-display)}
          - Parent Address: {(trip parent)}
        """
      %-  some
      """
      {key-or-address-b58}
      {info}
      - Version: {<version>}
      ---

      """
    =.  active-master.state  `master-key
    =.  keys.state  new-keys
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Imported Keys

        {(zing key-list)}
        """
        [%exit 0]
    ==
  ::
  ++  do-watch-address
    |=  =cause:wt
    ?>  ?=(%watch-address -.cause)
    :_  state(keys (watch-addr:put:v address.cause))
    :~  :-  %markdown
        %-  crip
        """
        ## Imported watch-only address

        - Imported address: {<address.cause>}
        """
        [%exit 0]
    ==
  ::
  ::++  do-watch-first-name
  ::  |=  =cause:wt
  ::  ?>  ?=(%watch-first-name -.cause)
  ::  =/  first-name=hash:transact  (from-b58:hash:transact first-name.cause)
  ::  =/  maybe-lock=(unit lock:transact)  lock.cause
  ::  =/  first-name-b58=@t  (to-b58:hash:transact first-name)
  ::  :_  state(keys (watch-first-name:put:v first-name maybe-lock))
  ::  :~  :-  %markdown
  ::      %-  crip
  ::      """
  ::      ## Imported watch-only first name

  ::      - First name: {(trip first-name-b58)}
  ::      - Lock info: {?~(maybe-lock "N/A" (trip (lock:v1:display:utils u.maybe-lock)))}

  ::      """
  ::      [%exit 0]
  ::  ==
  ::
  ::  +multisig-first-name: rebuild an m-of-n pkh lock from base58 participant
  ::  hashes and derive the note first-name used to watch/list/total it.
  ::  Returns the (markdown) error message on invalid input. Kept as a single
  ::  helper so watch, csv listing, and balance all derive identical names.
  ++  multisig-first-name
    |=  [m=@ participants=(list @t)]
    ^-  (each [first-name=hash:transact =lock:transact] @t)
    =/  participant-count=@ud  (lent participants)
    ?:  =(0 participant-count)
      [%| 'No pubkeys were provided for the multisig request.']
    ?:  ?|((lte m 0) (gth m participant-count))
      :-  %|
      %-  crip
      "Invalid m value: {<m>}. Must be > 0 and <= number of participant addresses ({<participant-count>})."
    =/  address-hash-set=(z-set:zo hash:transact)
      %+  roll  participants
      |=  [b58=@t acc=(z-set:zo hash:transact)]
      (~(put z-in:zo acc) (from-b58:hash:transact b58))
    =/  =lock:transact
      [%pkh m=m address-hash-set]~
    =/  first-name=hash:transact
      (first:nname:transact (hash:lock:transact lock))
    [%& first-name lock]
  ::
  ++  do-watch-address-multisig
    |=  =cause:wt
    ?>  ?=(%watch-address-multisig -.cause)
    =/  res  (multisig-first-name m.cause participants.cause)
    ?:  ?=(%| -.res)
      :_  state
      :~  [%markdown p.res]
          [%exit 0]
      ==
    =/  first-name=hash:transact  first-name.p.res
    =/  first-name-b58=@t  (to-b58:hash:transact first-name)
    =.  keys.state  (watch-first-name:put:v first-name `lock.p.res)
    ::  The on-chain protocol-fund coinbase notes do NOT carry this canonical
    ::  multisig first-name: +make-name:coinbase wraps protocol-fund-address as a single
    ::  %pkh, so every fund note shares +fund-note-firstname instead. When the
    ::  watched multisig IS the protocol fund (its lock-root == protocol-fund-address),
    ::  also watch that wrapped first-name so the fund notes are actually
    ::  discovered; +pull:locks resolves them back to this multisig for signing.
    =/  is-fund=?  =(protocol-fund-address:transact (hash:lock:transact lock.p.res))
    =/  fund-note-name-b58=@t  (to-b58:hash:transact fund-note-firstname:transact)
    =?  keys.state  is-fund
      (watch-first-name:put:v fund-note-firstname:transact `lock.p.res)
    =/  keys=tape
      %-  zing
      %+  join  "\0a    "
      %+  turn
        participants.cause
      |=  k=@t
      """
          - {(trip k)}
      """
    =/  fund-note-line=tape
      ?.  is-fund  ""
      """
      \0a- Protocol-fund note name (also watched): {(trip fund-note-name-b58)}
      """
    =/  summary=@t
      %-  crip
      """
      ## Imported multisig watch

      - First name: {(trip first-name-b58)}
      - Required Signatures: {<m.cause>}
      - Signers:
          {keys}
      {fund-note-line}
      """
    :_  state
    :~  [%markdown summary]
        [%exit 0]
    ==
  ::
  ::  File-based extended import must report parsing/credential failures,
  ::  rather than allowing the outer crash consumer to report success.
  ++  do-import-extended-checked
    |=  =cause:wt
    ?>  ?=(%import-extended-checked -.cause)
    =/  result  (mule |.((do-import-extended cause)))
    ?-  -.result
      %.y  p.result
      %.n
        :_  state
        ~[[%markdown '## Extended key import rejected: invalid key material; wallet unchanged.'] [%exit 1]]
    ==
  ::
  ++  do-import-extended
    |=  =cause:wt
    ?>  ?=(?(%import-extended %import-extended-checked) -.cause)
    ::  log only non-secret metadata (key type, protocol version, depth, public
    ::  fingerprint), never the raw extended key.
    =/  core  (from-extended-key:s10 extended-key.cause)
    =/  valid-material=?
      ?.  ?=(%import-extended-checked -.cause)
        %.y
      ?&  !inf.pub:core
          (lth prv:core n:core)
          (based:schnorr-pubkey:transact pub:core)
      ==
    ?>  valid-material
    =/  is-private=?  !=(0 prv:core)
    %-  (debug "import-extended: type={<?:(is-private %prv %pub)>} v={<protocol-version:core>} dep={<dep:core>} pub={<(en:base58:wrap public-key:core)>}")
    =/  key-type=?(%pub %prv)  ?:(is-private %prv %pub)
    =/  coil-key=key:wt
      ?:  is-private
        [%prv private-key:core]
      [%pub public-key:core]
    =/  protocol-version=@  protocol-version:core
    =/  [imported-coil=coil:wt public-coil=coil:wt]
      ?+    protocol-version  ~|('unsupported protocol version' !!)
           %0
        :-  [%0 coil-key chain-code:core]
        [%0 [%pub public-key] chain-code]:core
      ::
           %1
         :-  [%1 coil-key chain-code:core]
         [%1 [%pub public-key] chain-code]:core
      ==
    =/  key-label=@t
      ?:  is-private
        (crip "imported-private-{<(end [3 4] public-key:core)>}")
      (crip "imported-public-{<(end [3 4] public-key:core)>}")
    ::  A root import may add a master, but must not silently switch an
    ::  existing wallet's active tree. Switching uses the explicit command.
    ?:  =(0 dep:core)
      =/  previous-master=(unit coil:wt)  active-master.state
      =.  active-master.state  (some public-coil)
      =.  keys.state  (key:put:v imported-coil ~ `key-label)
      =.  keys.state  (key:put:v public-coil ~ `key-label)
      =.  active-master.state
        ?~  previous-master
          (some public-coil)
        previous-master
      =/  extended-type=tape  ?:(is-private "private" "public")
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          ## Imported {extended-type} key

          - Imported Extended Key: {(trip extended-key.cause)}
          - Assigned Label: {(trip key-label)}
          - {?~(previous-master "Set as active master key" "Active master key unchanged")}
          """
          [%exit 0]
      ==
    ::  otherwise, import as derived key
    ::  first validate that this key is actually a child of the current master
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          ## Import failed

          Cannot import derived key: no active master key set
          """
          [%exit 1]
      ==
    =/  master-pubkey-coil=coil:wt  (public:active:wt active-master.state)
    =/  expected-children=(set coil:wt)
      +:(derive-child:v ind:core)
    =/  imported-pubkey=@  public-key:core
    ::  find the public key coil from the derived children set
    =/  expected-pubkey-coil=(unit coil:wt)
      %-  ~(rep in expected-children)
      |=  [=coil:wt acc=(unit coil:wt)]
      ?^  acc  acc
      ?:  ?=(%pub -.key.coil)
        `coil
      ~
    ?~  expected-pubkey-coil
      ~|("no public key found in derived children - this should not happen" !!)
    =/  expected-pubkey=@  p.key.u.expected-pubkey-coil
    ?.  =(imported-pubkey expected-pubkey)
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          ## Import Failed

          Imported key at index {<ind:core>} does not match expected child of master key

          - Imported Public Key: {<imported-pubkey>}
          - Expected Public Key: {<expected-pubkey>}
          """
          [%exit 1]
      ==
    ::  key is valid, proceed with import
    =.  keys.state  (key:put:v imported-coil `ind:core `key-label)
    =/  extended-type=tape  ?:(is-private "private" "public")
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Imported {extended-type} Key

        - Imported Extended Key: {(trip extended-key.cause)}
        - Assigned Label: {(trip key-label)}
        - Index: {<ind:core>}
        - Verified as child of active master key
        """
        [%exit 0]
    ==
  ::
  ++  do-export-keys
    |=  =cause:wt
    ?>  ?=(%export-keys -.cause)
    =/  keys-list=(list [trek meta:wt])
      ~(tap of keys.state)
    =/  dat-jam  (jam keys-list)
    =/  path=@t  'keys.export'
    =/  =effect:wt  [%file %write path dat-jam]
    :_  state
    :~  effect
        :-  %markdown
        %-  crip
        """
        ## Exported Keys

        - Path: {<path>}
        """
        [%exit 0]
    ==
  ::
  ++  do-export-master-pubkey
    |=  =cause:wt
    ?>  ?=(%export-master-pubkey -.cause)
    %-  (debug "export-master-pubkey")
    ?~  active-master.state
      %-  (warn "wallet: no active keys available for export")
      [[%exit 0]~ state]
    =/  master-coil=coil:wt  ~(master get:v %pub)
    ?.  ?=(%pub -.key.master-coil)
      %-  (warn "wallet: fatal: master pubkey malformed")
      [[%exit 0]~ state]
    =/  dat-jam=@  (jam master-coil)
    =/  addr-b58=@t  ~(address to-b58:coil:wt master-coil)
    =/  extended-key=@t
      =/  core  (from-public:s10 ~(keyc get:coil:wt master-coil))
      extended-public-key:core
    =/  file-path=@t  'master-pubkey.export'
    =/  version=@  -.master-coil
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Exported Master Public Key

        - Extended Key: {(trip extended-key)}
        - Address: {(trip addr-b58)}
        - Version: {<version>}
        - File: {(trip file-path)}
        """
        [%exit 0]
        [%file %write file-path dat-jam]
    ==
  ::
  ++  do-import-master-pubkey
    |=  =cause:wt
    ?>  ?=(%import-master-pubkey -.cause)
    %-  (debug "import-master-pubkey: {<coil.cause>}")
    =/  raw-coil=*  coil.cause
    =/  master-pubkey-coil=coil:wt
      ;;  coil:wt
      ?:  ?&  ?=(^ raw-coil)
              ?|  ?=(%0 -.raw-coil)
                  ?=(%1 -.raw-coil)
              ==
          ==
        ::  already coil-v3 format
        raw-coil
      ::  old coil-v0 format, convert to coil-v3
      ::  raw-coil is coil-data [=key =cc], wrap as [%0 coil-data]
      [%0 +.raw-coil]
    =.  active-master.state  (some master-pubkey-coil)
    =/  label  `(crip "master-public-{<(end [3 4] p.key.master-pubkey-coil)>}")
    =.  keys.state  (key:put:v master-pubkey-coil ~ label)
    =/  addr-b58=@t  ~(address to-b58:coil:wt master-pubkey-coil)
    =/  version=@  -.master-pubkey-coil
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Imported Master Public Key

        - Address: {(trip addr-b58)}
        - Version: {<version>}
        """
        [%exit 0]
    ==
  ::
  ++  do-import-seed-phrase
    |=  =cause:wt
    ?>  ?=(%import-seed-phrase -.cause)
    ::  We do not need to reverse the endian-ness of the seed phrase
    ::  because the bip39 code expects a tape.
    ::  TODO: move this conversion into s10
    =/  mnem=tape  (trip seed-phrase.cause)
    ::  Reject phrases that are not valid BIP39 mnemonics
    ::  (word count, wordlist membership, checksum) so a mistyped or invalid
    ::  phrase cannot silently import a different wallet than intended.
    ?~  (from-mnemonic:bip39 mnem)
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          ## Invalid Seed Phrase

          The provided phrase is not a valid BIP39 mnemonic. Check the word
          count (12/15/18/21/24), the spelling of each word against the BIP39
          English wordlist, and the checksum. No wallet was imported.
          """
          [%exit 1]
      ==
    =/  seed=byts  [64 (to-seed:bip39 mnem "")]
    =/  cor  (from-seed:s10 seed version.cause)
    =/  [master-pubkey-coil=coil:wt master-privkey-coil=coil:wt]
      ?-    version.cause
          %0
        :-  [%0 [%pub public-key] chain-code]:cor
        [%0 [%prv private-key] chain-code]:cor
      ::
          %1
        :-  [%1 [%pub public-key] chain-code]:cor
        [%1 [%prv private-key] chain-code]:cor
      ==
    =.  active-master.state  (some master-pubkey-coil)
    =/  public-label  `(crip "master-public-{<(end [3 4] public-key:cor)>}")
    =/  private-label  `(crip "master-private-{<(end [3 4] public-key:cor)>}")
    =.  keys.state  (key:put:v master-privkey-coil ~ private-label)
    =.  keys.state  (key:put:v master-pubkey-coil ~ public-label)
    =.  keys.state  (seed:put:v seed-phrase.cause)
    %-  (debug "active-master.state: {<active-master.state>}")
    =/  version=@  version.cause
    =/  address=@t  ~(address to-b58:coil:wt master-pubkey-coil)
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Master Key (Imported)

        - Address: {(trip address)}
        - Version: {<version>}
        """
        [%exit 0]
    ==
  ::
  ++  do-send-tx
    |=  =cause:wt
    ?>  ?=(%send-tx -.cause)
    %-  (debug "send-tx: creating raw-tx")
    =/  =transaction:wt  dat.cause
    =/  transaction-name=@t  name.transaction
    =/  =spends:transact  spends.transaction
    =/  metadata=metadata:wt  metadata.transaction
    =/  =witness-data:wt  witness-data.transaction
    =/  signed-spends=spends:v1:transact
      (apply:witness-data:wt witness-data spends)
    =/  raw=raw-tx:v1:transact  (new:raw-tx:v1:transact signed-spends)
    =/  =tx:v1:transact  (new:tx:v1:transact raw height.balance.state)
    =/  fees=@  (roll-fees:spends:v1:transact signed-spends)
    ::  Consensus word-count min-fee for the fully signed spends. Both block
    ::  inclusion and mempool admission reject a short fee, so surface the
    ::  paid-vs-required comparison before broadcast.
    =/  min-fee=@  (calculate-min-fee:spends:t [signed-spends height.balance.state])
    =/  fee-ok=?  (gte fees min-fee)
    =/  tx-display=@t
      %:  transaction:v1:display:utils
          transaction-name
          outputs.tx
          fees
          metadata
          get-note:v
          `witness-data
      ==
    =+  data=data:*blockchain-constants:transact
    =/  valid=(reason:dumb ~)
      %-  validate-with-context:spends:t
      [(zh-molt:hz notes.balance.state) signed-spends +(height.balance.state) max-size.data bythos-phase.bc.state]
    ?-    -.valid
        %.y
      =/  nock-cause=$>(%fact cause:dumb)
        [%fact %0 %heard-tx raw]
      %-  (debug "send-tx: made raw-tx, sending poke request over grpc")
      ::  we currently do not need to assign pids. shim is here in case
      =/  pid  *@
      =/  msg=@t
        %-  crip
        """
        ## Broadcast Tx
        - TX {(trip (to-b58:hash:transact id.raw))} passed local validation and was broadcast to the node.
        - NOTE: this only means it entered the mempool -- it is NOT yet mined. Track it with `nockchain-wallet tx-status {(trip (to-b58:hash:transact id.raw))}`.
        - Fee: paid {(trip (format-ui:common:display:utils fees))} nicks, consensus minimum {(trip (format-ui:common:display:utils min-fee))} nicks{?:(fee-ok "" " -- WARNING: fee is below the consensus minimum; nodes will reject it at mempool admission")}.
        ---

        """
      :_  state
      :~  [%markdown msg]
          [%grpc %poke pid nock-cause]
          [%nockchain-grpc %send-tx raw]
          [%exit 0]
      ==
    ::
        %.n
      =/  msg=@t
          %-  crip
          """
          # TX Validation Failed

          Failed to validate the correctness of transaction {(trip transaction-name)}.
          Reason: {(trip p.valid)}

          {(trip tx-display)}
          ---

          """
      %-  (debug "{(trip msg)}")
      :_  state
      :~
        [%markdown msg]
        [%exit 1]
      ==
    ==
  ::
  ++  do-show-tx
    |=  =cause:wt
    ?>  ?=(%show-tx -.cause)
    %-  (debug "show-tx: displaying transaction")
    =/  =transaction:wt  dat.cause
    =/  transaction-name=@t  name.transaction
    =/  =spends:transact  spends.transaction
    =/  metadata=metadata:wt  metadata.transaction
    =/  fees=@  (roll-fees:spends:v1:transact spends)
    =/  =raw-tx:v1:transact  (new:raw-tx:v1:transact spends)
    =/  =tx:v1:transact  (new:tx:v1:transact raw-tx height.balance.state)
    =/  markdown-text=@t
      %:  transaction:v1:display:utils
          transaction-name
          outputs.tx
          fees
          metadata
          get-note:v
          `witness-data.transaction
      ==
    :_  state
    :~
      [%markdown markdown-text]
      [%exit 0]
    ==
  ::
  ++  do-list-active-addresses
    |=  =cause:wt
    ?>  ?=(%list-active-addresses -.cause)
    =/  base58-sign-keys=(list tape)
      %+  turn  ~(coils get:v %pub)
      |=  =coil:wt
      =/  version=@  -.coil
      =/  address=@t  ~(address to-b58:coil:wt coil)
      """
      - Address: {(trip address)}
      - Version: {<version>}
      ---

      """
    =/  base58-watch-addrs=(list tape)
      %+  turn  watch-addrs:get:v
      |=  key-b58=@t
      """
      - {<key-b58>}
      ---

      """
    =/  base58-watch-locks=(list tape)
      %+  turn  watch-locks:get:v
      |=  [name-b58=@t lock-b58=@t]
      """
      - First Name: {(trip name-b58)}
      {(trip lock-b58)}
      ---

      """
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Addresses -- Signing

        {?~(base58-sign-keys "No pubkeys found" (zing base58-sign-keys))}

        ## Addresses -- Watch Only

        {?~(base58-watch-addrs "No pubkeys found" (zing base58-watch-addrs))}

        ## Lock First Names -- Watch Only

        {?~(base58-watch-locks "No watch only locks found" (zing base58-watch-locks))}

        """
        [%exit 0]
    ==
  ::
  ++  do-show-key-tree
    |=  =cause:wt
    ?>  ?=(%show-key-tree -.cause)
    |^
    =/  include-values=?  include-values.cause
    =/  entries=(list [trek meta:wt])  ~(tap of keys.state)
    =/  root=trek  (pave /keys)
    =/  init=[seen=(set trek) ordered=(list trek)]
      [(~(put in *(set trek)) root) ~[root]]
    =/  final=[seen=(set trek) ordered=(list trek)]
      %+  roll  entries
      |=  [[path=trek meta=meta:wt] acc=[seen=(set trek) ordered=(list trek)]]
      ^-  [seen=(set trek) ordered=(list trek)]
      (add-prefixes (prefixes path) acc)
    =/  paths=(list trek)
      (flop ordered.final)
    =/  lines=(list tape)
      %+  turn  paths
      |=  path=trek
      (render-line path include-values)
    =/  tree-text=tape
      %-  zing
      %+  turn  lines
      |=  line=tape
      (weld line "\0a")
    :_  state
    :~
      :-  %markdown
      %-  crip
      """
      ## Key Tree

      ```
      {tree-text}
      ```

      """
      [%exit 0]
    ==
    ::
    ++  prefixes
      |=  path=trek
      ^-  (list trek)
      =|  acc=(list trek)
      =|  cur=trek
      |-  ^-  (list trek)
      ?~  path
        (flop acc)
      =.  cur  (snoc cur i.path)
      =.  acc  [cur acc]
      $(path t.path)
    ::
    ++  add-prefixes
      |=  [paths=(list trek) acc=[seen=(set trek) ordered=(list trek)]]
      ^-  [seen=(set trek) ordered=(list trek)]
      =/  seen=(set trek)  seen.acc
      =/  ordered=(list trek)  ordered.acc
      |-
      ?~  paths
        [seen ordered]
      =/  path=trek  i.paths
      ?:  (~(has in seen) path)
        $(paths t.paths)
      =.  seen  (~(put in seen) path)
      =.  ordered  [path ordered]
      $(paths t.paths)
    ::
    ++  render-line
      |=  [path=trek include-values=?]
      ^-  tape
      =/  len=@ud  (lent path)
      =/  depth=@ud  ?:(=(0 len) 0 (dec len))
      =/  indent=tape  (indent depth)
      =/  path-text=tape  (spud (pout path))
      =/  base=tape  (weld indent path-text)
      =/  value=(unit meta:wt)  (~(get of keys.state) path)
      ?~  value
        base
      ?:  include-values
        (weld base (weld "\0a {indent}  -> " (summarize-meta u.value indent)))
      base
    ::
    ++  indent
      |=  depth=@ud
      ^-  tape
      =|  i=@ud
      =|  acc=tape
      |-  ^-  tape
      ?:  =(i depth)
        acc
      $(i +(i), acc (weld acc "  "))
    ::
    ++  summarize-meta
      |=  [=meta:wt indent=tape]
      ^-  tape
      ?-  -.meta
          %coil  (summarize-coil p.meta)
          %label  "label {<p.meta>}"
          %seed  "seed {<p.meta>}"
          %watch-key  "watch-key {<p.meta>}"
          %first-name  (summarize-first-name indent +.meta)
      ==
    ::
    ++  summarize-first-name
      |=  [indent=tape first-name=hash:transact lock=(unit lock:transact)]
      ^-  tape
      """
      first-name {(trip (to-b58:hash:transact first-name))}
      """
    ::
    ++  summarize-coil
      |=  =coil:wt
      ^-  tape
      =/  version-text=tape  (scow %ud -.coil)
      =/  key-type=@tas
        =<  -
        ~(key get:coil:wt coil)
      =/  type-text=tape  (scow %tas key-type)
      "coil {version-text} {type-text}"
    ::
    ++  pout
      |=  pit=pith
      ^-  path
      %+  turn  pit
      |=  iot=iota
      ^-  @ta
      ?-  iot
        @tas  iot
        [%ub @]  (scot %ub +.iot)
        [%uc @]  (scot %uc +.iot)
        [%ud @]  (scot %ud +.iot)
        [%ui @]  (scot %ui +.iot)
        [%ux @]  (scot %ux +.iot)
        [%uv @]  (scot %uv +.iot)
        [%uw @]  (scot %uw +.iot)
        [%sb @]  (scot %sb +.iot)
        [%sc @]  (scot %sc +.iot)
        [%sd @]  (scot %sd +.iot)
        [%si @]  (scot %si +.iot)
        [%sx @]  (scot %sx +.iot)
        [%sv @]  (scot %sv +.iot)
        [%sw @]  (scot %sw +.iot)
        [%da @]  (scot %da +.iot)
        [%dr @]  (scot %dr +.iot)
        [%f ?]   (scot %f +.iot)
        [%n ~]   (scot %n ~)
        [%if @]  (scot %if +.iot)
        [%is @]  (scot %is +.iot)
        [%t @]   (scot %tas +.iot)
        [%ta @]  (scot %tas +.iot)
        [%p @]   (scot %p +.iot)
        [%q @]   (scot %q +.iot)
        [%rs @]  (scot %rs +.iot)
        [%rd @]  (scot %rd +.iot)
        [%rh @]  (scot %rh +.iot)
        [%rq @]  (scot %rq +.iot)
      ==
    --
  ::
  ++  do-show-seed-phrase
    |=  =cause:wt
    ?>  ?=(%show-seed-phrase -.cause)
    %-  (debug "show-seed-phrase")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot show seed phrase without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    =/  =meta:wt  seed:get:v
    =/  version=@  -.u.active-master.state
    =/  seed-phrase=@t
      ?:  ?=(%seed -.meta)
        +.meta
      %-  crip
      "no seed-phrase found"
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Show Seed Phrase
        Store this seedphrase in a safe place. Keep note of the version
        - Seed Phrase: {<seed-phrase>}
        - Version: {<version>}
        """
        [%exit 0]
    ==
  ::
  ++  do-show-master-zpub
    |=  =cause:wt
    ?>  ?=(%show-master-zpub -.cause)
    %-  (debug "show-master-zpub")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot show master pubkey without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    =/  =coil:wt  ~(master get:v %pub)
    =/  extended-key=@t  (extended-key:coil:wt coil)
    =/  version=@  -.coil
    =/  address=@t  ~(address to-b58:coil:wt coil)
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Show Master Extended Public Key

        - Extended Public Key: {(trip extended-key)} (save for import)
        - Corresponding Address: {(trip address)}
        - Version: {<version>}
        """
        [%exit 0]
    ==
  ::
  ++  do-show-master-zprv
    |=  =cause:wt
    ?>  ?=(%show-master-zprv -.cause)
    %-  (debug "show-master-zprv")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot show master privkey without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    =/  [version=@ extended-key=@t]
      =/  =coil:wt  ~(master get:v %prv)
      [`@`-.coil (extended-key:coil:wt coil)]
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Master Extended Private Key (zprv)

        - Extended Private Key: {(trip extended-key)} (save for import)
        - Version: {<version>}
        """
        [%exit 0]
    ==
  ::
  ++  do-show-master-prv
    |=  =cause:wt
    ?>  ?=(%show-master-prv -.cause)
    %-  (debug "show-master-prv")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot show master private key without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    =/  =coil:wt  ~(master get:v %prv)
    =/  version=@  -.coil
    =/  private-key-b58=@t  (crip (en:base58:wrap p.key.coil))
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Master Private Key (base58)

        - Private Key: {(trip private-key-b58)}
        - Version: {<version>}
        """
        [%exit 0]
    ==
  ::
  ++  do-list-notes
    |=  =cause:wt
    ?>  ?=(%list-notes -.cause)
    %-  (debug "list-notes")
    :_  state
    :~  :-  %markdown
      %-  crip
      %+  welp
      """
      ## Wallet Notes
      - Height: {(trip (format-ui:common:display:utils height.balance.state))}
      - Block id: {(trip (to-b58:hash:transact block-id.balance.state))}

      """
      =-  ?:  =("" -)  "No notes found"  -
      %-  zing
      %+  turn  ~(val z-by:zo notes.balance.state)
      |=  note=nnote:transact
      ?^  -.note
        (trip (note:v0:display:utils note))
      (trip (note-from-balance:v1:display:utils note))
      ::
      [%exit 0]
    ==
  ::
  ++  do-list-notes-by-address
    |=  =cause:wt
    ?>  ?=(%list-notes-by-address -.cause)
    =/  [matching-notes=(list [name=nname:transact note=nnote:transact]) pkh=(unit hash:transact)]
      ::  v0 address case
      ?:  (gte (met 3 address.cause) 132)
        =/  target-pubkey=schnorr-pubkey:transact
          (from-b58:schnorr-pubkey:transact address.cause)
        =/  notes
        %+  skim  ~(tap z-by:zo notes.balance.state)
        |=  [name=nname:transact note=nnote:transact]
        ::  skip v1 notes
        ?@  -.note  %.n
        ::  this should cover all cases because we only
        ::  sync coinbase notes or non-coinbase notes with m=1 locks.
        (~(has z-in:zo pubkeys.sig.note) target-pubkey)
        [notes ~]
      ::  v1 address case
      =/  target-pkh=hash:transact
        (from-b58:hash:transact address.cause)
      =/  notes
      %+  skim  ~(tap z-by:zo notes.balance.state)
      |=  [name=nname:transact note=nnote:transact]
      ::  skip v0 notes
      ?^  -.note  %.n
      ::  look for coinbase notes with target-pkh
      ::  or notes with simple 1-of-1 lock containing
      =+  simple-fn=(simple:v1:first-name:t target-pkh)
      =+  coinbase-fn=(coinbase:v1:first-name:t target-pkh)
      ?|  =(simple-fn -.name.note)
          =(coinbase-fn -.name.note)
      ==
      [notes (some target-pkh)]
    :_  state
    :~  :-  %markdown
        %-  crip
        %+  welp
          """
          ## Wallet Notes for Address {(trip address.cause)}
          - Height: {(trip (format-ui:common:display:utils height.balance.state))}
          - Block id: {(trip (to-b58:hash:transact block-id.balance.state))}

          """
        =-  ?:  =("" -)  "No notes found"  -
        %-  zing
        %+  turn  matching-notes
        |=  [* =nnote:transact]
        %-  trip
        ?^  -.nnote
          (note:v0:display:utils nnote)
        (note-from-balance:v1:display:utils nnote)
        ::
        [%exit 0]
    ==
  ::
  ++  do-list-notes-by-address-csv
    |=  =cause:wt
    ?>  ?=(%list-notes-by-address-csv -.cause)
    =/  matching-notes=(list [name=nname:transact note=nnote:transact])
      ::  v0 address case
      ?:  (gte (met 3 address.cause) 132)
        =/  target-pubkey=schnorr-pubkey:transact
          (from-b58:schnorr-pubkey:transact address.cause)
        %+  skim  ~(tap z-by:zo notes.balance.state)
        |=  [name=nname:transact note=nnote:transact]
        ::  skip v1 notes
        ?@  -.note  %.n
        ::  this should cover all cases because we only
        ::  sync coinbase notes or non-coinbase notes with m=1 locks.
        (~(has z-in:zo pubkeys.sig.note) target-pubkey)
      ::  v1 address case
      =/  target-pkh=hash:transact
        (from-b58:hash:transact address.cause)
      %+  skim  ~(tap z-by:zo notes.balance.state)
      |=  [name=nname:transact note=nnote:transact]
      ::  skip v0 notes
      ?^  -.note  %.n
      ::  look for coinbase notes with target-pkh
      ::  or notes with simple 1-of-1 lock containing
      =+  simple-fn=(simple:v1:first-name:t target-pkh)
      =+  coinbase-fn=(coinbase:v1:first-name:t target-pkh)
      ?|  =(simple-fn -.name.note)
          =(coinbase-fn -.name.note)
      ==
    =/  csv-header=tape
      "version,name_first,name_last,assets,block_height,source_hash"
    =/  csv-rows=(list tape)
      %+  turn  matching-notes
      |=  [name=nname:transact note=nnote:transact]
      ?^  -.note
        ::  v0 note
        =+  version=0
        =/  name-b58=[first=@t last=@t]  (to-b58:nname:transact name)
        =/  source-hash-b58=@t  (to-b58:hash:transact p.source.note)
        """
        {(ui-to-tape:utils version)},{(trip first.name-b58)},{(trip last.name-b58)},{(ui-to-tape:utils assets.note)},{(ui-to-tape:utils origin-page.note)},{(trip source-hash-b58)}
        """
      ::  v1 note
      =+  version=1
      =/  name-b58=[first=@t last=@t]  (to-b58:nname:transact name)
      =/  source-hash-b58=@t  'N/A'
      """
      {(ui-to-tape:utils version)},{(trip first.name-b58)},{(trip last.name-b58)},{(ui-to-tape:utils assets.note)},{(ui-to-tape:utils origin-page.note)},{(trip source-hash-b58)}
      """
    =/  csv-content=tape
      %+  welp  csv-header
      %+  welp  "\0a"
      %-  zing
      %+  turn  csv-rows
      |=  row=tape
      "{row}\0a"
    =/  filename=@t
      %-  crip
      "notes-{(trip address.cause)}.csv"
    =/  markdown=tape
      """
      ## Result
      Output csv written to {(trip filename)} in current working directory
      """
    :_  state
    :~  [%file %write filename (crip csv-content)]
        [%markdown (crip markdown)]
        [%exit 0]
    ==
  ::
  ::  +resolve-watched-multisig: look up a base58 first-name among the wallet's
  ::  watched multisigs. Errors (as markdown) if it is not currently watched, so
  ::  listing/balance only ever works for a multisig added via `watch multisig`.
  ++  resolve-watched-multisig
    |=  first-name-b58=@t
    ^-  (each [first-name=hash:transact lock=(unit lock:transact)] @t)
    =/  entry  (watch-first-name-by-b58:get:v first-name-b58)
    ?~  entry
      :-  %|
      %-  crip
      """
      No watched multisig found for first name {(trip first-name-b58)}.
      Add it first with `nockchain-wallet watch multisig`, then sync.
      """
    [%& name.u.entry lock.u.entry]
  ::
  ++  do-list-notes-by-multisig-csv
    |=  =cause:wt
    ?>  ?=(%list-notes-by-multisig-csv -.cause)
    =/  res  (resolve-watched-multisig first-name.cause)
    ?:  ?=(%| -.res)
      :_  state
      :~  [%markdown p.res]
          [%exit 0]
      ==
    =/  first-name=hash:transact  first-name.p.res
    =/  first-name-b58=@t  (to-b58:hash:transact first-name)
    =/  matching-notes=(list [name=nname:transact note=nnote:transact])
      %+  skim  ~(tap z-by:zo notes.balance.state)
      |=  [name=nname:transact note=nnote:transact]
      =(first-name ~(first-name get:nnote:transact note))
    =/  csv-header=tape
      "version,name_first,name_last,assets,block_height,source_hash"
    =/  csv-rows=(list tape)
      %+  turn  matching-notes
      |=  [name=nname:transact note=nnote:transact]
      ?^  -.note
        ::  v0 note
        =+  version=0
        =/  name-b58=[first=@t last=@t]  (to-b58:nname:transact name)
        =/  source-hash-b58=@t  (to-b58:hash:transact p.source.note)
        """
        {(ui-to-tape:utils version)},{(trip first.name-b58)},{(trip last.name-b58)},{(ui-to-tape:utils assets.note)},{(ui-to-tape:utils origin-page.note)},{(trip source-hash-b58)}
        """
      ::  v1 note
      =+  version=1
      =/  name-b58=[first=@t last=@t]  (to-b58:nname:transact name)
      =/  source-hash-b58=@t  'N/A'
      """
      {(ui-to-tape:utils version)},{(trip first.name-b58)},{(trip last.name-b58)},{(ui-to-tape:utils assets.note)},{(ui-to-tape:utils origin-page.note)},{(trip source-hash-b58)}
      """
    =/  csv-content=tape
      %+  welp  csv-header
      %+  welp  "\0a"
      %-  zing
      %+  turn  csv-rows
      |=  row=tape
      "{row}\0a"
    =/  filename=@t
      %-  crip
      "notes-multisig-{(trip first-name-b58)}.csv"
    =/  markdown=tape
      """
      ## Result
      Output csv written to {(trip filename)} in current working directory
      """
    :_  state
    :~  [%file %write filename (crip csv-content)]
        [%markdown (crip markdown)]
        [%exit 0]
    ==
  ::
  ++  do-show-balance-multisig
    |=  =cause:wt
    ?>  ?=(%show-balance-multisig -.cause)
    =/  res  (resolve-watched-multisig first-name.cause)
    ?:  ?=(%| -.res)
      :_  state
      :~  [%markdown p.res]
          [%exit 0]
      ==
    =/  first-name=hash:transact  first-name.p.res
    =/  first-name-b58=@t  (to-b58:hash:transact first-name)
    =/  matching-notes=(list nnote:transact)
      %+  skim  ~(val z-by:zo notes.balance.state)
      |=  note=nnote:transact
      =(first-name ~(first-name get:nnote:transact note))
    =/  [total-notes=@ total-nicks=coins:transact]
      %+  roll  matching-notes
      |=  [note=nnote:transact [len=@ acc=coins:transact]]
      [+(len) (add acc assets.note)]
    =/  block-b58=@t  (to-b58:hash:transact block-id.balance.state)
    =/  lock-line=tape
      ?~  lock.p.res  ""
      "\0a- Lock: {(trip (lock:v1:display:utils u.lock.p.res))}"
    :_  state
    :~  :-  %markdown
        %-  crip
        %+  welp
          """
          ## Multisig Balance
          Balance for watch-only multisig (first name {(trip first-name-b58)})
          - Wallet balance from block {(trip block-b58)} at height {(trip (format-ui:common:display:utils height.balance.state))}
          - Number of Notes: {(trip (format-ui:common:display:utils total-notes))}
          - Balance: {(trip (format-ui:common:display:utils total-nicks))} nicks
          """
        lock-line
        [%exit 0]
    ==
  ::
  ++  do-create-tx
    |=  =cause:wt
    ?>  ?=(%create-tx -.cause)
    =/  tx-cause=create-tx-cause:wt  +.cause
    %-  (debug "create-tx: {<names.tx-cause>}")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot create a transaction without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    =/  [=transaction:wt lock-roots-to-watch=(z-set:zo [hash:transact (unit lock:transact)])]
      (build-create-tx tx-cause)
    =/  effects=(list effect:wt)
      (save-transaction transaction save-raw-tx.tx-cause)
    ?:  ?=(~ lock-roots-to-watch)
      [effects state]
    :-  effects
    state(keys (watch-root-locks lock-roots-to-watch))
  ::
  ++  do-create-tx-batch
    |=  =cause:wt
    ?>  ?=(%create-tx-batch -.cause)
    %-  (debug "create-tx-batch: {<(lent requests.cause)>} request(s)")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot create a transaction without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    ?~  requests.cause
      [[%exit 0]~ state]
    =/  built=(list [tx-ser=transaction:wt save-raw-tx=? roots=(z-set:zo [hash:transact (unit lock:transact)])])
      %+  turn  requests.cause
      |=  tx-cause=create-tx-cause:wt
      =/  [tx-ser=transaction:wt roots=(z-set:zo [hash:transact (unit lock:transact)])]
        (build-create-tx tx-cause)
      [tx-ser save-raw-tx.tx-cause roots]
    =/  effects=(list effect:wt)
      (save-transactions-batch built)
    =/  lock-roots-to-watch=(z-set:zo [hash:transact (unit lock:transact)])
      %+  roll  built
      |=  [[tx-ser=transaction:wt save-raw-tx=? roots=(z-set:zo [hash:transact (unit lock:transact)])] acc=(z-set:zo [hash:transact (unit lock:transact)])]
      (~(uni z-in:zo acc) roots)
    ?:  ?=(~ lock-roots-to-watch)
      [effects state]
    :-  effects
    state(keys (watch-root-locks lock-roots-to-watch))
  ::
  ++  build-create-tx
    |=  cause=create-tx-cause:wt
    ^-  [transaction=transaction:wt lock-roots-to-watch=(z-set:zo [hash:transact (unit lock:transact)])]
    =/  names=(list nname:transact)
      (parse-create-tx-names names.cause)
    =/  orders=(list order:wt)  orders.cause
    =/  sign-keys=(list schnorr-seckey:transact)
      ?~  sign-keys.cause
        ~[(sign-key:get:v ~)]
      %+  turn  u.sign-keys.cause
      |=  key-info=[child-index=@ud hardened=?]
      (sign-key:get:v [~ key-info])
    ::  For multisig spends the note-data omits the lock, so reconstruct the
    ::  m-of-n input lock from the supplied participants (same construction as
    ::  `watch multisig`) and hand it to the builder as the input lock.
    =/  supplied-input-lock=(unit lock:transact)
      ?~  multisig.cause
        ~
      =/  res  (multisig-first-name m.u.multisig.cause participants.u.multisig.cause)
      ?:  ?=(%| -.res)
        ~|(p.res !!)
      `lock.p.res
    =/  =transaction:wt
      %:  ~(build tx-builder bc.state)
        names
        orders
        fee.cause
        allow-low-fee.cause
        sign-keys
        refund-pkh.cause
        get-note:v
        supplied-input-lock
        include-data.cause
        selection-strategy.cause
        height.balance.state
      ==
    =/  lock-roots-to-watch=(z-set:zo [hash:transact (unit lock:transact)])
      (gather-watch-roots orders)
    [transaction lock-roots-to-watch]
  ::
  ++  parse-create-tx-names
    |=  raw-names=(list [first=@t last=@t])
    ^-  (list nname:transact)
    %+  turn  raw-names
    |=  [first=@t last=@t]
    (from-b58:nname:transact [first last])
  ::
  ++  transaction-file-path
    |=  tx-ser=transaction:wt
    ^-  @t
    (crip "./txs/{(trip name.tx-ser)}.tx")
  ::
  ++  transaction-write-files
    |=  [tx-ser=transaction:wt save-raw-tx=?]
    ^-  (list [path=@t contents=@])
    =/  =raw-tx:v1:transact  (new:raw-tx:v1:transact spends.tx-ser)
    =/  transaction-jam=@  (jam tx-ser)
    =/  tx-path=@t  (transaction-file-path tx-ser)
    ?.  save-raw-tx
      ~[[tx-path transaction-jam]]
    =/  hashable-path=@t
      %-  crip
      "./txs-debug/{(trip name.tx-ser)}-hashable.jam"
    =/  raw-tx-path=@t
      %-  crip
      "./txs-debug/{(trip name.tx-ser)}.jam"
    :~  [hashable-path (jam [leaf+%1 (hashable:spends:transact spends.tx-ser)])]
        [tx-path transaction-jam]
        [raw-tx-path (jam raw-tx)]
    ==
  ::
  ++  save-transaction
    |=  [tx-ser=transaction:wt save-raw-tx=?]
    ^-  (list effect:wt)
    =/  =raw-tx:v1:transact  (new:raw-tx:v1:transact spends.tx-ser)
    =/  =tx:v1:transact  (new:tx:v1:transact raw-tx height.balance.state)
    =/  =witness-data:wt  witness-data.tx-ser
    =/  fees=@  (roll-fees:spends:v1:transact spends.tx-ser)
    =/  tx-path=@t  (transaction-file-path tx-ser)
    =/  markdown-text=@t
      %:  transaction:v1:display:utils
          name.tx-ser
          outputs.tx
          fees
          metadata.tx-ser
          get-note:v
          `witness-data
      ==
    %-  (debug "saving transaction to {<tx-path>}")
    =/  files=(list [path=@t contents=@])
      (transaction-write-files tx-ser save-raw-tx)
    =/  write-effect=effect:wt
      ?.  save-raw-tx
        [%file %write tx-path (jam tx-ser)]
      [%file %batch-write files]
    =.  markdown-text
      ;:  (cury cat 3)
        '\0a## Create Tx'
        '\0a - Saved transaction to '
        tx-path
        '\0a '
        markdown-text
      ==
    ~[write-effect [%markdown markdown-text]]
  ::
  ++  save-transactions-batch
    |=  txs=(list [tx-ser=transaction:wt save-raw-tx=? roots=(z-set:zo [hash:transact (unit lock:transact)])])
    ^-  (list effect:wt)
    =/  files=(list [path=@t contents=@])
      %-  zing
      %+  turn  txs
      |=  [tx-ser=transaction:wt save-raw-tx=? roots=(z-set:zo [hash:transact (unit lock:transact)])]
      (transaction-write-files tx-ser save-raw-tx)
    ~[[%file %batch-write files]]
  ::
  ++  gather-watch-roots
    |=  orders=(list order:wt)
    ^-  (z-set:zo [hash:transact (unit lock:transact)])
    %-  z-silt:zo
    %+  murn  orders
    |=  ord=order:wt
    ?-    -.ord
        %pkh  ~
    ::
        %multisig
      =/  allowed=(z-set:zo hash:transact)  (z-silt:zo participants.ord)
      =/  lock  [%pkh [m=threshold.ord allowed]]~
      %-  some
      :-  (hash:lock:transact lock)
      `lock
    ::
        %lock-root
      `[root.ord ~]
    ::
        %bridge-deposit
      `[root.ord ~]
    ::
        %bridge-withdrawal
      `[root.ord ~]
    ==
  ::
  ++  watch-root-locks
    |=  roots=(z-set:zo [hash:transact (unit lock:transact)])
    ^-  keys:wt
    %-  ~(rep z-in:zo roots)
    |=  [[root=hash:transact lock=(unit lock:transact)] acc=_keys.state]
    %-  watch-first-name:put:v
    [(first:nname:transact root) lock]
  ::
  ++  do-keygen
    |=  =cause:wt
    ?>  ?=(%keygen -.cause)
    =+  [seed-phrase=@t cor]=(gen-master-key:s10 entropy.cause salt.cause)
    =/  [master-public-coil=coil:wt master-private-coil=coil:wt]
      :-  [%1 [%pub public-key] chain-code]:cor
      [%1 [%prv private-key] chain-code]:cor
    =/  old-active  active-master.state
    =.  active-master.state  (some master-public-coil)
    %-  (debug "keygen: public key: {<(en:base58:wrap public-key:cor)>}")
    ::  log only the public key; the seed phrase / zprv are revealed only by the
    ::  explicit show-seed-phrase / show-master-zprv commands.
    =/  pub-label  `(crip "master-public-{<(end [3 4] public-key:cor)>}")
    =/  prv-label  `(crip "master-public-{<(end [3 4] public-key:cor)>}")
    =.  keys.state  (key:put:v master-public-coil ~ pub-label)
    =.  keys.state  (key:put:v master-private-coil ~ prv-label)
    =.  keys.state  (seed:put:v seed-phrase)
    =/  extended-private=@t  extended-private-key:cor
    =/  extended-public=@t  extended-public-key:cor
    =/  addr-b58=@t  ~(address to-b58:coil:wt master-public-coil)
    ::  If there was already an active master address, set it back to the old master address
    ::  The new keys generated are stored in the keys state and the user can manually
    ::  switch to them by running `set-active-master-address`
    =?  active-master.state  ?=(^ old-active)
      old-active
    =/  active-addr=@t  (to-b58:active:wt active-master.state)
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Generated New Master Key (version 1)
        - Added keys to wallet.
        - Active master key is set to {(trip active-addr)}.
          - To switch the active address, run `nockchain-wallet set-active-master-address <master-address>`.
          - To see the available master addresses, run `nockchain-wallet list-master-addresses`.
          - To see the current active address and its child keys, run `nockchain-wallet list-active-addresses`.

        ### Address
        {(trip addr-b58)}

        ### Extended Private Key (save this for import)
        {(trip extended-private)}

        ### Extended Public Key (save this for import)
        {(trip extended-public)}

        ### Seed Phrase (save this for import)
        {<seed-phrase>}

        ### Version (keep this for import with seed phrase)
        1

        """
        [%exit 0]
    ==
  ::
  ::  Verify retained child material before deriving or writing any keys.
  ::  The index is supplied independently; ancestry in the input is not used.
  ++  do-recover-child
    |=  =cause:wt
    ?>  ?=(%recover-child -.cause)
    ?:  (gte i.cause (bex 31))
      child-recovery-failed
    ?~  active-master.state
      child-recovery-failed
    ?:  &(hardened.cause !~(master has:v %prv))
      child-recovery-failed
    =/  result  (mule |.((do-derive-child cause)))
    ?-  -.result
      %.y  p.result
      %.n  child-recovery-failed
    ==
  ::
  ++  child-recovery-failed
    ^-  [(list effect:wt) state:wt]
    :_  state
    ~[[%markdown '## Child recovery rejected: key material does not match the active parent and supplied index; wallet unchanged.'] [%exit 1]]
  ::
  ::  derives child keys of current master key
  ::  at index `i`. this will overwrite existing paths if
  ::  the master key changes
  ++  do-derive-child
    |=  =cause:wt
    ?>  ?=(?(%derive-child %recover-child) -.cause)
    =/  index
      ?:  hardened.cause
        (add i.cause (bex 31))
      i.cause
    ::  The returned core and stored coils share key material and protocol version.
    ::  The core additionally retains depth, index, and parent fingerprint.
    =/  [child-core=_(from-private:s10 *keyc:s10) derived-keys=(set coil:wt)]
      (derive-child:v index)
    =/  material-matches=?
      ?.  ?=(%recover-child -.cause)
        %.y
      =/  retained  (from-extended-key:s10 extended-key.cause)
      ?&  =(public-key:retained public-key:child-core)
          =(chain-code:retained chain-code:child-core)
          =(protocol-version:retained protocol-version:child-core)
          |(=(0 prv:retained) =(prv:retained prv:child-core))
      ==
    ?.  material-matches
      child-recovery-failed
    =/  label=(unit @tas)
      ?:  ?=(%derive-child -.cause)
        label.cause
      ~
    =.  keys.state
      %-  ~(rep in derived-keys)
      |=  [=coil:wt keys=_keys.state]
      =.  keys.state  keys
      (key:put:v coil `index label)
    =/  key-text=tape
      %-  zing
      %+  turn  ~(tap in derived-keys)
      |=  =coil:wt
      =/  version=@  -.coil
      =/  ext-key=@t
        ?:  ?=(%prv -.key.coil)
          extended-private-key:child-core
        extended-public-key:child-core
      =/  address=@t
        ?:  ?=(%prv -.key.coil)
          'N/A (private key)'
        ~(address to-b58:coil:wt coil)
      =/  key-type=tape
        ?:  ?=(%pub -.key.coil)
          "Extended Public Key"
        "Extended Private Key"
      """
      - {key-type}: {(trip ext-key)}
      - Address: {(trip address)}
      - Version: {<version>}
      ---

      """
    :_  state
    :~
      :-  %markdown
      %-  crip
      """
      ## Derive Child

      ### Derived Keys
      {key-text}
      """
      [%exit 0]
    ==
  ::
  ++  do-sign-message
    |=  =cause:wt
    ?>  ?=(%sign-message -.cause)
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot sign a message without active master address set. Please import a master key / seed phrase or generate a new one.
          """
          [%exit 0]
      ==
    =/  sk=schnorr-seckey:transact  (sign-key:get:v sign-key.cause)
    =/  msg-belts=page-msg:transact  (new:page-msg:transact `cord`msg.cause)
    ?.  (validate:page-msg:transact msg-belts)
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          # Message could not be converted to a list of based elements, cannot sign

          ### Message

          {(trip `@t`msg.cause)}

          """
          [%exit 1]
      ==
    =/  digest  (hash:page-msg:transact msg-belts)
    =/  sig=schnorr-signature:transact
      %+  sign:affine:belt-schnorr:cheetah:z
        sk
      digest
    =/  sig-hash  (hash:schnorr-signature:transact sig)
    =/  sig-jam=@  (jam sig)
    =/  path=@t  'message.sig'
    =/  markdown-text=@t
      %-  crip
      """
      # Message signed, signature saved to message.sig

      ### Message

      {(trip `@t`msg.cause)}

      ### Signature (Hashed)

      {(trip (to-b58:hash:transact sig-hash))}

      """
    :_  state
    :~  [%file %write path sig-jam]
        [%markdown markdown-text]
        [%exit 0]
    ==
  ::
  ++  do-verify-message
    |=  =cause:wt
    ?>  ?=(%verify-message -.cause)
    =/  sig=schnorr-signature:transact
      (need ((soft schnorr-signature:transact) (cue sig.cause)))
    =/  pk=schnorr-pubkey:transact
      (from-b58:schnorr-pubkey:transact pk-b58.cause)
    =/  msg-belts=page-msg:transact  (new:page-msg:transact `cord`msg.cause)
    ?.  (validate:page-msg:transact msg-belts)
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          # Message could not be converted to a list of based elements, cannot verify signature

          ### Message

          {(trip `@t`msg.cause)}

          """
          [%exit 1]
      ==
    =/  digest  (hash:page-msg:transact msg-belts)
    =/  ok=?
      %:  verify:affine:belt-schnorr:cheetah:z
          pk
          digest
          sig
      ==
    :_  state
    :~  :-  %markdown
        ?:  ok  '# Valid signature, message verified'  '# Invalid signature, message not verified'
        [%exit ?:(ok 0 1)]
    ==
  ::
  ++  do-sign-hash
    |=  =cause:wt
    ?>  ?=(%sign-hash -.cause)
    ::  sign-hash signs a caller-supplied opaque Tip5 digest with the spend key,
    ::  which is not bound to a human-readable purpose; emit a warning and prefer
    ::  sign-message for human-readable payloads.
    =/  sk=schnorr-seckey:transact  (sign-key:get:v sign-key.cause)
    =/  digest=hash:transact  (from-b58:hash:transact hash-b58.cause)
    =/  sig=schnorr-signature:transact
      %+  sign:affine:belt-schnorr:cheetah:z
        sk
      digest
    =/  sig-jam=@  (jam sig)
    =/  path=@t  'hash.sig'
    :_  state
    :~  [%file %write path sig-jam]
        :-  %markdown
        %-  crip
        """
        ## Hash signed, signature saved to hash.sig

        > **WARNING:** you signed an opaque hash with your spend key. If this
        > hash was a transaction sig-hash, this signature can authorize a spend
        > of your funds. Only sign hashes you produced yourself. For
        > human-readable payloads use `sign-message` instead.
        """
        [%exit 0]
    ==
  ::
  ++  do-verify-hash
    |=  =cause:wt
    ?>  ?=(%verify-hash -.cause)
    =/  sig=schnorr-signature:transact
      (need ((soft schnorr-signature:transact) (cue sig.cause)))
    =/  pk=schnorr-pubkey:transact
      (from-b58:schnorr-pubkey:transact pk-b58.cause)
    =/  digest=hash:transact  (from-b58:hash:transact hash-b58.cause)
    =/  ok=?
      %:  verify:affine:belt-schnorr:cheetah:z
          pk
          digest
          sig
      ==
    :_  state
    :~  :-  %markdown
        ?:  ok  '# Valid signature, hash verified'  '# Invalid signature, hash not verified'
        [%exit ?:(ok 0 1)]
    ==
    ::
  ++  do-list-master-addresses
    |=  =cause:wt
    ?>  ?=(%list-master-addresses -.cause)
    %-  (debug "list-master-addresses")
    =/  master-addrs=(list tape)
      %+  turn
        master-addresses:get:v
      |=  [version=@ addr=@t]
      =?  addr  =(addr (to-b58:active:wt active-master.state))
        (cat 3 addr ' **(active)**')
      """
      - Address: {(trip addr)}
      - Version: {<version>}
      ---

      """
    :_  state
    :~  :-  %markdown
        %-  crip
        """
        ## Master Address Information
        Note: Addresses are the same as pubkeys for v0 keys. For v1 keys, the address is the hash of the public key.

        {(zing master-addrs)}
        """
        [%exit 0]
    ==
  ::
  ++  do-set-active-master-address
    |=  =cause:wt
    ?>  ?=(%set-active-master-address -.cause)
    %-  (debug "set-active-master-address")
    =/  addr-b58=@t  address-b58.cause
    =/  =coil:wt  (master-by-addr:get:v addr-b58)
    :_  state(active-master `coil)
    :~  :-  %markdown
        %-  crip
        """
        ## Set Active Master Address To:

        - {(trip addr-b58)}
        """
        [%exit 0]
    ==
  ::
  ++  do-sign-multisig-tx
    |=  =cause:wt
    ?>  ?=(%sign-multisig-tx -.cause)
    |^
    %-  (debug "sign-multisig-tx: {<name.dat.cause>}")
    ?~  active-master.state
      :_  state
      :~  :-  %markdown
          %-  crip
          """
          Cannot sign without active master address. Please import a master key.
          """
          [%exit 1]
      ==
    =/  =transaction:wt  dat.cause
    =/  =witness-data:wt  witness-data.transaction
    ?>  ?&  ?=(%1 -.witness-data)
            ?=(%1 -.inputs.metadata.transaction)
        ==
    =/  =spends:v1:transact  spends.transaction
    ::  Verify multisig scope invariants before signing:
    ::  every spend must be v1 with matching input metadata and LockMerkleProof,
    ::  a multisig PKH threshold (m >= 2), and one shared input lock first-name.
    =/  spend-entries=(list [name=nname:transact =spend:v1:transact])
      ~(tap z-by:zo spends)
    ?~  spend-entries
      :_  state
      :~  [%markdown '\0a## Error signing multisig\0a- Invalid or mismatched spend/metadata/witness input set.']
          [%exit 1]
      ==
    ?:  ?|  !=(~(wyt z-by:zo spends) ~(wyt z-by:zo p.inputs.metadata.transaction))
            !=(~(wyt z-by:zo spends) ~(wyt z-by:zo p.witness-data))
        ==
      :_  state
      :~  [%markdown '\0a## Error signing multisig\0a- Invalid or mismatched spend/metadata/witness input set.']
          [%exit 1]
      ==
    =/  first-lock-name=hash:transact  -.name.i.spend-entries
    =/  scope-valid=?
      %+  levy  `(list [name=nname:transact =spend:v1:transact])`spend-entries
      |=  [name=nname:transact =spend:v1:transact]
      ?.  ?=(%1 -.spend)
        %.n
      ?.  =(-.name first-lock-name)
        %.n
      =/  meta-sc=(unit spend-condition:transact)
        (~(get z-by:zo p.inputs.metadata.transaction) name)
      =/  wd-entry=(unit witness:transact)
        (~(get z-by:zo p.witness-data) name)
      ?~  meta-sc  %.n
      ?~  wd-entry  %.n
      =/  lmp=lock-merkle-proof:v1:transact  lmp.witness.+.spend
      =/  lmp-sc=spend-condition:transact
        ?:  ?=([%full * * *] lmp)
          =+  [ver sc ax mp]=lmp
          sc
        =+  [sc ax mp]=lmp
        sc
      ?&  =(lmp lmp.u.wd-entry)
          =(u.meta-sc lmp-sc)
          (check:lock-merkle-proof:v1:transact lmp -.name)
          %+  lien  u.meta-sc
          |=  lp=lock-primitive:transact
          ?.  ?=(%pkh -.lp)
            %.n
          (gte m.+.lp 2)
      ==
    ?.  scope-valid
      :_  state
      :~  [%markdown '\0a## Error signing multisig\0a- Refusing to co-sign: all inputs must share one multisig (m >= 2) lock matching their LockMerkleProof.']
          [%exit 1]
      ==
    ::  get sign-keys from wallet
    ::  if sign-keys is not provided, use master key
    =/  sign-keys=(list schnorr-seckey:transact)
      ?~  sign-keys.cause
        ~[(sign-key:get:v ~)]
      %+  turn  u.sign-keys.cause
      |=  key-info=[child-index=@ud hardened=?]
      (sign-key:get:v [~ key-info])
    =+  num-keys-provided=(lent sign-keys)
    =/  signer-pkhs=(z-set:zo hash:transact)
      %-  z-silt:zo
      %+  turn  sign-keys
      |=  sk=schnorr-seckey:transact
      %-  hash:schnorr-pubkey:transact
      %-  from-sk:schnorr-pubkey:transact
      (to-atom:schnorr-seckey:transact sk)
    ::
    ::  we assume that there is at most one pkh in a single-spend condition
    =/  pkh-lps=(z-map:zo nname:transact pkh:v1:transact)
      %-  ~(rep z-by:zo p.inputs.metadata.transaction)
      |=  $:  [k=nname:transact v=spend-condition:transact]
              acc=(z-map:zo nname:transact pkh:v1:transact)
          ==
      ?~  v
        acc
      ?:  ?=(%pkh -.i.v)
        (~(put z-by:zo acc) k +.i.v)
      $(v t.v)
    =/  not-required=(z-set:zo hash:transact)
      %-  ~(rep z-by:zo pkh-lps)
      |=  $:  [k=* =pkh:v1:transact]
              acc=(z-set:zo hash:transact)
          ==
      %-  ~(uni z-in:zo acc)
      (~(dif z-in:zo signer-pkhs) h.pkh)
    ?^  not-required
      =/  pkhs-list=@t
        %+  roll  ~(tap z-in:zo `(z-set:zo hash:transact)`not-required)
        |=  [=hash:transact acc=@t]
        ;:  (cury cat 3)
            acc
            '\0a  - '
            (to-b58:hash:transact hash)
        ==
      =/  markdown-text=@t
        ;:  (cury cat 3)
            '\0a## Error signing multisig'
            '\0a- Attempted to sign transaction with keys that are not required by inputs.'
            '\0a- PKHs that are not required: '
            pkhs-list
        ==
      :_  state
      :~  [%exit 1]
          [%markdown markdown-text]
      ==
    ::  sign all spends with all sign-keys
    =.  witness-data
      :-  %1
      %-  ~(rep z-by:zo spends)
      |=  $:  [name=nname:transact =spend:v1:transact]
              wd=(z-map:zo nname:transact witness:transact)
          ==
      ?>  ?=(%1 -.spend)
      =+  sig-hash=(sig-hash:spend-1:v1:transact +.spend)
      =+  curr-witness=(~(got z-by:zo p.witness-data) name)
      =+  curr-pkh=(~(got z-by:zo pkh-lps) name)
      =+  num-signed=~(wyt z-by:zo pkh.curr-witness)
      ?:  =(m.curr-pkh num-signed)
        ~|  ^-  @t
            ;:  (cury cat 3)
                'No more signatures are required to spend note: '
                (name:v1:display:utils name)
                '. Providing more signatures than required will result in an invalid transaction.'
            ==
        !!
      =+  num-needed=(sub m.curr-pkh num-signed)
      ?:  (gth num-keys-provided num-needed)
        ~|  ^-  @t
            ;:  (cury cat 3)
                'Number of sign keys exceeds the required remaining signatures. '
                'Needed: '
                (format-ui:common:display:utils num-needed)
                ', but provided: '
                (format-ui:common:display:utils num-keys-provided)
            ==
        !!
      %+  ~(put z-by:zo wd)  name
      %+  roll  sign-keys
      |=  [sk=schnorr-seckey:transact acc=_curr-witness]
      (sign:witness:transact acc sk sig-hash)
    (save-signed-transaction transaction(witness-data witness-data) sign-keys)
    ::
    ++  save-signed-transaction
      |=  [=transaction:wt sign-keys=(list schnorr-seckey:transact)]
      ^-  [(list effect:wt) state:wt]
      =/  transaction-jam  (jam transaction)
      =/  path=@t
        %-  crip
        "./txs/{(trip name.transaction)}.tx"
      %-  (debug "saving signed transaction to {<path>}")
      =/  =witness-data:wt  witness-data.transaction
      ?>  ?=(%1 -.witness-data)
      =/  sign-pkhs=@t
        %+  roll  sign-keys
        |=  [sk=schnorr-seckey:transact pkhs-list=@t]
        ;:  (cury cat 3)
            pkhs-list
            '\0a  - '
            %-  to-b58:hash:transact
            %-  hash:schnorr-pubkey:transact
            %-  from-seckey:schnorr-pubkey:transact
            sk
        ==
      =/  markdown-text=@t
        %-  crip
        """

        ### Transaction Signed

        - Transaction {(trip name.transaction)} has been signed with: {(trip sign-pkhs)}
        - Saved to: {(trip path)}

        ### Witness Data
        {(trip (witness-data:v1:display:utils witness-data))}

        """
      =/  =effect:wt  [%file %write path transaction-jam]
      :_  state
      :~  [%file %write path transaction-jam]
          [%markdown markdown-text]
          [%exit 0]
      ==
    --
  ::
  ::++  do-show-multisig-tx
  ::  |=  =cause:wt
  ::  ?>  ?=(%show-multisig-tx -.cause)
  ::  %-  (debug "show-multisig-tx: {<name.dat.cause>}")
  ::  =/  =transaction:wt  dat.cause
  ::  =/  =spends:transact  spends.transaction
  ::  =/  metadata=metadata:wt  metadata.transaction
  ::  =/  fees=@  (roll-fees:spends:v1:transact spends)
  ::  =/  =raw-tx:v1:transact  (new:raw-tx:v1:transact spends)
  ::  =/  =tx:v1:transact  (new:tx:v1:transact raw-tx height.balance.state)
  ::  ::  count signatures
  ::  =/  sig-count=@ud
  ::    %+  roll  ~(val z-by:zo spends)
  ::    |=  [spend=spend:v1:transact count=@ud]
  ::    ?-    -.spend
  ::        %0  count
  ::        %1
  ::      =/  sigs=(list *)  ~(tap z-in:zo pkh.witness.spend)
  ::      (add count (lent sigs))
  ::    ==
  ::  ::  extract required m from lock (if possible)
  ::  =/  required-m=(unit @ud)
  ::    =/  first-spend=(unit [name=nname:transact spend=spend:v1:transact])
  ::      %-  mole
  ::      |.((head ~(tap z-by:zo spends)))
  ::    ?~  first-spend  ~
  ::    ?-    -.spend.u.first-spend
  ::        %0  ~
  ::        %1
  ::      =/  first-seed=(unit seed:v1:transact)
  ::        %-  mole
  ::        |.
  ::        (head ~(tap z-in:zo seeds.spend.u.first-spend))
  ::      ?~  first-seed  ~
  ::      ::  would need to decode lock from lock-root to get m
  ::      ::  for now just show ~
  ::      ~
  ::    ==
  ::  =/  markdown-text=@t
  ::    %-  crip
  ::    """
  ::    # Multisig Transaction Details

  ::    Transaction: {(trip name.transaction)}
  ::    Total signatures: {<sig-count>}
  ::    {?~(required-m "" "Required signatures: {<u.required-m>}\0a")}
  ::    Fee: {(trip (format-ui:common:display:utils fees))} nicks

  ::    ## Outputs

  ::    {(trip (transaction:v1:display:utils name.transaction outputs.tx fees metadata.transaction))}
  ::    """
  ::  :_  state
  ::  :~  [%markdown markdown-text]
  ::      [%exit 0]
  ::  ==
  ::::
  --  ::+poke
--
