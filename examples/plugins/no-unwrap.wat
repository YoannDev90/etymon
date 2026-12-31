;; A check plugin that reports every file whose text contains `unwrap`.
;;
;; It is written in the text format on purpose: a plugin is a file you can read
;; before you run it. Install it by copying it into `.etymon/plugins/` with a
;; `.wasm` name; the host accepts the text form as well as the binary one.
;;
;; The request is a JSON document, and this guest reads it the way a plugin that
;; does not want a JSON library would: it finds the pattern, then walks back to
;; the `"path":"` that opened the file the pattern is in.
(module
  (memory (export "memory") 2)
  (global $next (mut i32) (i32.const 16384))

  ;; The manifest, answered by `etymon_manifest`.
  (data (i32.const 16) "{\"abi\":1,\"name\":\"no-unwrap\",\"kind\":\"check\",\"version\":\"1\",\"description\":\"Reports files that call unwrap().\"}")
  ;; The empty answer.
  (data (i32.const 4096) "{\"problems\":[]}")
  ;; The needle, and the two halves of the answer.
  (data (i32.const 8192) "unwrap")
  (data (i32.const 8224) "\"path\":\"")
  (data (i32.const 8240) "{\"problems\":[{\"path\":\"")
  (data (i32.const 8288) "\",\"severity\":\"error\",\"code\":\"no-unwrap\",\"message\":\"do not call unwrap()\"}]}")

  ;; Whether `needle[0..nlen]` starts at `at`.
  (func $match (param $at i32) (param $needle i32) (param $nlen i32) (result i32)
    (local $j i32)
    (block $differ
      (loop $inner
        (if (i32.ge_u (local.get $j) (local.get $nlen)) (then (return (i32.const 1))))
        (if (i32.ne
              (i32.load8_u (i32.add (local.get $at) (local.get $j)))
              (i32.load8_u (i32.add (local.get $needle) (local.get $j))))
          (then (br $differ)))
        (local.set $j (i32.add (local.get $j) (i32.const 1)))
        (br $inner)))
    (i32.const 0))

  ;; The address of the first `needle` in `haystack[0..len]`, or -1.
  (func $find (param $hay i32) (param $len i32) (param $needle i32) (param $nlen i32) (result i32)
    (local $i i32)
    (block $none
      (loop $outer
        (if (i32.gt_u (i32.add (local.get $i) (local.get $nlen)) (local.get $len))
          (then (br $none)))
        (if (call $match (i32.add (local.get $hay) (local.get $i)) (local.get $needle) (local.get $nlen))
          (then (return (i32.add (local.get $hay) (local.get $i)))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $outer)))
    (i32.const -1))

  ;; The address of the last `needle` that starts before `before`, or -1. It walks
  ;; back from `before - nlen`, so every read stays at or below the hit and the walk
  ;; cannot leave the request however many files the request names.
  (func $last (param $hay i32) (param $before i32) (param $needle i32) (param $nlen i32) (result i32)
    (local $at i32)
    (local.set $at (i32.sub (local.get $before) (local.get $nlen)))
    (block $none
      (loop $back
        (if (i32.lt_s (local.get $at) (local.get $hay)) (then (br $none)))
        (if (call $match (local.get $at) (local.get $needle) (local.get $nlen))
          (then (return (local.get $at))))
        (local.set $at (i32.sub (local.get $at) (i32.const 1)))
        (br $back)))
    (i32.const -1))

  ;; The offset of the next `"` at or after `at`, or -1.
  (func $quote (param $at i32) (param $limit i32) (result i32)
    (loop $scan
      (if (i32.ge_u (local.get $at) (local.get $limit)) (then (return (i32.const -1))))
      (if (i32.eq (i32.load8_u (local.get $at)) (i32.const 34)) (then (return (local.get $at))))
      (local.set $at (i32.add (local.get $at) (i32.const 1)))
      (br $scan))
    (i32.const -1))

  ;; Copies `len` bytes from `src` to `dst`, and answers the end of `dst`.
  (func $copy (param $dst i32) (param $src i32) (param $len i32) (result i32)
    (memory.copy (local.get $dst) (local.get $src) (local.get $len))
    (i32.add (local.get $dst) (local.get $len)))

  ;; Grows the memory by whole pages when the request does not fit, so a batch of
  ;; files larger than the initial pages still runs. A guest that does not grow is
  ;; refused by the host, with its own name in the error.
  (func (export "etymon_alloc") (param $len i32) (result i32)
    (local $p i32) (local $end i32) (local $short i32)
    (local.set $p (global.get $next))
    (local.set $end (i32.add (local.get $p) (local.get $len)))
    (if (i32.gt_u (local.get $end) (i32.shl (memory.size) (i32.const 16)))
      (then
        (local.set $short
          (i32.sub (local.get $end) (i32.shl (memory.size) (i32.const 16))))
        (drop (memory.grow
          (i32.add (i32.shr_u (i32.sub (local.get $short) (i32.const 1)) (i32.const 16))
                   (i32.const 1))))))
    (global.set $next (local.get $end))
    (local.get $p))

  (func (export "etymon_manifest") (result i64)
    (i64.or
      (i64.shl (i64.const 16) (i64.const 32))
      (i64.const 107)))

  (func (export "etymon_run") (param $req i32) (param $len i32) (result i64)
    (local $hit i32) (local $path i32) (local $end i32) (local $out i32) (local $start i32)
    ;; The request buffer is dead once this call starts, so the next `etymon_alloc`
    ;; begins again after the answer area instead of walking the memory up.
    (global.set $next (i32.const 16384))
    (local.set $hit (call $find (local.get $req) (local.get $len) (i32.const 8192) (i32.const 6)))
    (if (i32.lt_s (local.get $hit) (i32.const 0))
      (then (return (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const 15)))))
    (local.set $path (call $last (local.get $req) (local.get $hit) (i32.const 8224) (i32.const 8)))
    (if (i32.lt_s (local.get $path) (i32.const 0))
      (then (return (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const 15)))))
    (local.set $start (i32.add (local.get $path) (i32.const 8)))
    (local.set $end (call $quote (local.get $start) (i32.add (local.get $req) (local.get $len))))
    (if (i32.lt_s (local.get $end) (i32.const 0))
      (then (return (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const 15)))))
    (local.set $out (call $copy (i32.const 12288) (i32.const 8240) (i32.const 22)))
    (local.set $out (call $copy (local.get $out) (local.get $start) (i32.sub (local.get $end) (local.get $start))))
    (local.set $out (call $copy (local.get $out) (i32.const 8288) (i32.const 75)))
    (i64.or
      (i64.shl (i64.const 12288) (i64.const 32))
      (i64.extend_i32_u (i32.sub (local.get $out) (i32.const 12288))))))
