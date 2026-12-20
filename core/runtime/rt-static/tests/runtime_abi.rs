use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use bitmunk_rt::*;

fn str_to_rust(s: BmStr) -> String {
    s.to_owned_string()
}

fn cstr_bm(s: &str) -> BmStr {
    let cs = CString::new(s).unwrap();
    unsafe { bm_str_from_cstr(cs.as_ptr()) }
}

#[test]
fn arc_alloc_retain_release_calls_drop_once() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn drop_cb(ptr: *mut c_void) {
        let val = unsafe { *(ptr as *const u64) };
        assert_eq!(val, 0xDEAD_BEEF_CAFE_BABE);
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
    DROPS.store(0, Ordering::SeqCst);
    unsafe {
        let p = bm_arc_alloc(8, Some(drop_cb));
        assert!(!p.is_null());
        assert_eq!(p as usize % 16, 0);
        *(p as *mut u64) = 0xDEAD_BEEF_CAFE_BABE;
        let p2 = bm_arc_retain(p);
        assert_eq!(p, p2);
        bm_arc_release(p);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        bm_arc_release(p2);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn strings_and_utf8_safety() {
    let a = cstr_bm("  hello ");
    let b = cstr_bm("🦀!  ");
    let ab = bm_str_concat(a, b);
    assert_eq!(str_to_rust(ab), "  hello 🦀!  ");
    assert_eq!(bm_str_len(ab), "  hello 🦀!  ".len() as u64);

    let trimmed = bm_str_trim(ab);
    assert_eq!(str_to_rust(trimmed), "hello 🦀!");
    assert!(bm_str_contains(trimmed, cstr_bm("🦀")));
    assert!(bm_str_starts_with(trimmed, cstr_bm("hello")));
    assert!(bm_str_ends_with(trimmed, cstr_bm("!")));
    assert_eq!(bm_str_char_at(trimmed, 6), '🦀' as u32);
    assert_eq!(bm_str_char_at(trimmed, 99), 0);

    // Slice landing inside the 4-byte crab emoji must not panic or produce invalid UTF-8
    let sliced = bm_str_slice(trimmed, 6, 8);
    assert_eq!(str_to_rust(sliced), "");
    let crab = bm_str_slice(trimmed, 6, 10);
    assert_eq!(str_to_rust(crab), "🦀");
    let head = bm_str_slice(trimmed, 0, 5);
    assert_eq!(str_to_rust(head), "hello");

    let n = bm_int_to_str(-42);
    assert!(bm_str_eq(n, cstr_bm("-42")));
    let mut parsed_i = 0i64;
    assert!(unsafe { bm_str_parse_i64(n, &mut parsed_i) });
    assert_eq!(parsed_i, -42);

    let f = bm_float_to_str(3.5);
    let mut parsed_f = 0.0f64;
    assert!(unsafe { bm_str_parse_f64(f, &mut parsed_f) });
    assert!((parsed_f - 3.5).abs() < 1e-12);

    assert_eq!(str_to_rust(bm_bool_to_str(true)), "true");
    assert_eq!(str_to_rust(bm_bool_to_str(false)), "false");

    // Static literal (arc == NULL) release is a safe no-op
    let lit = BmStr {
        ptr: b"static".as_ptr(),
        len: 6,
        arc: std::ptr::null_mut(),
    };
    let lit2 = bm_str_retain(lit);
    bm_str_release(lit2);
    bm_str_release(lit);

    // Release owned strings
    for s in [a, b, ab, trimmed, sliced, crab, head, n, f] {
        bm_str_release(s);
    }
}

#[test]
fn bytes_decimal_uuid_time_strbuf() {
    unsafe {
        let raw = [1u8, 2, 3, 4];
        let b1 = bm_bytes_from_raw(raw.as_ptr(), raw.len() as u64);
        let b2 = bm_bytes_retain(b1);
        assert!(bm_bytes_eq(b1, b2));
        assert_eq!(bm_bytes_len(b1), 4);
        bm_bytes_release(b2);
        bm_bytes_release(b1);

        let mut d1 = BmDecimal::default();
        let mut d2 = BmDecimal::default();
        let mut d3 = BmDecimal::default();
        assert!(bm_dec_from_str(cstr_bm("0.1"), &mut d1));
        assert!(bm_dec_from_str(cstr_bm("0.2"), &mut d2));
        assert!(bm_dec_from_str(cstr_bm("0.3"), &mut d3));
        let sum = bm_dec_add(d1, d2);
        assert!(bm_dec_eq(sum, d3));
        assert_eq!(bm_dec_cmp(d1, d2), -1);
        let diff = bm_dec_sub(d3, d1);
        assert!(bm_dec_eq(diff, d2));
        let prod = bm_dec_mul(d1, d2);
        assert_eq!(str_to_rust(bm_dec_to_str(prod)), "0.02");
        let quot = bm_dec_div(prod, d1);
        assert!(bm_dec_eq(quot, d2));

        let u1 = bm_uuid_v4();
        let u1s = bm_uuid_to_str(u1);
        let mut u2 = BmUuid::default();
        assert!(bm_uuid_parse(u1s, &mut u2));
        assert!(bm_uuid_eq(u1, u2));
        bm_str_release(u1s);

        let t0 = bm_instant_now();
        bm_sleep_ms(15);
        assert!(bm_instant_elapsed_ms(t0) >= 5);

        let sb = bm_strbuf_new();
        bm_strbuf_push_str(sb, cstr_bm("hi "));
        let cs = CString::new("there").unwrap();
        bm_strbuf_push_cstr(sb, cs.as_ptr());
        bm_strbuf_push_char(sb, '!' as u32);
        let built = bm_strbuf_finish(sb);
        assert_eq!(str_to_rust(built), "hi there!");
        bm_str_release(built);
        bm_strbuf_free(sb);
    }
}

#[test]
fn cow_collections_list_map_set() {
    unsafe {
        // List CoW
        let mut l1 = bm_list_new(std::mem::size_of::<i64>());
        let v1: i64 = 10;
        let v2: i64 = 20;
        bm_list_push(&mut l1, &v1 as *const i64 as *const c_void);
        bm_list_push(&mut l1, &v2 as *const i64 as *const c_void);
        let mut l2 = bm_list_retain(l1);
        let v99: i64 = 99;
        assert!(bm_list_set(&mut l2, 0, &v99 as *const i64 as *const c_void));

        let mut out1 = 0i64;
        let mut out2 = 0i64;
        assert!(bm_list_get(l1, 0, &mut out1 as *mut i64 as *mut c_void));
        assert!(bm_list_get(l2, 0, &mut out2 as *mut i64 as *mut c_void));
        assert_eq!(out1, 10);
        assert_eq!(out2, 99);
        assert_eq!(bm_list_len(l1), 2);
        assert_eq!(bm_list_len(l2), 2);
        bm_list_release(l1);
        bm_list_release(l2);

        // Map deterministic insertion order + CoW
        let mut m1 = bm_map_new(std::mem::size_of::<i64>());
        for (k, v) in [("zeta", 1i64), ("alpha", 2), ("mid", 3)] {
            let ks = cstr_bm(k);
            bm_map_insert(&mut m1, ks, &v as *const i64 as *const c_void);
            bm_str_release(ks);
        }
        let mut m2 = bm_map_retain(m1);
        let v42 = 42i64;
        let ak = cstr_bm("alpha");
        bm_map_insert(&mut m2, ak, &v42 as *const i64 as *const c_void);

        assert_eq!(str_to_rust(bm_map_key_at(m1, 0)), "zeta");
        assert_eq!(str_to_rust(bm_map_key_at(m1, 1)), "alpha");
        assert_eq!(str_to_rust(bm_map_key_at(m1, 2)), "mid");
        assert!(bm_map_contains(m1, ak));
        let mut mv1 = 0i64;
        let mut mv2 = 0i64;
        assert!(bm_map_get(m1, ak, &mut mv1 as *mut i64 as *mut c_void));
        assert!(bm_map_get(m2, ak, &mut mv2 as *mut i64 as *mut c_void));
        assert_eq!(mv1, 2);
        assert_eq!(mv2, 42);
        assert!(bm_map_val_at(m1, 2, &mut mv1 as *mut i64 as *mut c_void));
        assert_eq!(mv1, 3);
        bm_str_release(ak);
        bm_map_release(m1);
        bm_map_release(m2);

        // Set deterministic insertion order + CoW
        let mut s1 = bm_set_new();
        bm_set_insert(&mut s1, cstr_bm("b"));
        bm_set_insert(&mut s1, cstr_bm("a"));
        bm_set_insert(&mut s1, cstr_bm("b"));
        assert_eq!(bm_set_len(s1), 2);
        let mut s2 = bm_set_retain(s1);
        bm_set_insert(&mut s2, cstr_bm("c"));
        assert_eq!(bm_set_len(s1), 2);
        assert_eq!(bm_set_len(s2), 3);
        assert!(bm_set_contains(s1, cstr_bm("a")));
        assert!(!bm_set_contains(s1, cstr_bm("c")));
        assert_eq!(str_to_rust(bm_set_at(s2, 0)), "b");
        assert_eq!(str_to_rust(bm_set_at(s2, 2)), "c");
        bm_set_release(s1);
        bm_set_release(s2);
    }
}

#[test]
fn json_roundtrip_and_crypto() {
    unsafe {
        let obj = bm_json_obj_new();
        bm_json_obj_set_str(obj, cstr_bm("name"), cstr_bm("bitmunk"));
        bm_json_obj_set_i64(obj, cstr_bm("count"), 7);
        bm_json_obj_set_f64(obj, cstr_bm("price"), 19.99);
        bm_json_obj_set_bool(obj, cstr_bm("ok"), true);
        bm_json_obj_set_null(obj, cstr_bm("empty"));
        let arr = bm_json_arr_new();
        let item = bm_json_obj_new();
        bm_json_obj_set_str(item, cstr_bm("k"), cstr_bm("v"));
        bm_json_arr_push(arr, item);
        bm_json_obj_set_json(obj, cstr_bm("items"), arr);

        let text = bm_json_stringify(obj);
        bm_json_free(obj);

        let mut err = BmStr::empty();
        let parsed = bm_json_parse(text, &mut err);
        assert!(!parsed.is_null());
        assert_eq!(bm_json_kind(parsed), BmJsonKind::Object);

        let name_f = bm_json_get_field(parsed, cstr_bm("name"));
        let mut s = BmStr::empty();
        assert!(bm_json_as_str(name_f, &mut s));
        assert_eq!(str_to_rust(s), "bitmunk");
        bm_str_release(s);

        let mut iv = 0i64;
        assert!(bm_json_as_i64(bm_json_get_field(parsed, cstr_bm("count")), &mut iv));
        assert_eq!(iv, 7);

        let mut fv = 0.0f64;
        assert!(bm_json_as_f64(bm_json_get_field(parsed, cstr_bm("price")), &mut fv));
        assert!((fv - 19.99).abs() < 1e-9);

        let mut dv = BmDecimal::default();
        assert!(bm_json_as_decimal(bm_json_get_field(parsed, cstr_bm("price")), &mut dv));
        assert_eq!(str_to_rust(bm_dec_to_str(dv)), "19.99");

        let mut bv = false;
        assert!(bm_json_as_bool(bm_json_get_field(parsed, cstr_bm("ok")), &mut bv));
        assert!(bv);

        let items_f = bm_json_get_field(parsed, cstr_bm("items"));
        assert_eq!(bm_json_kind(items_f), BmJsonKind::Array);
        assert_eq!(bm_json_len(items_f), 1);
        let elem0 = bm_json_at(items_f, 0);
        assert_eq!(bm_json_kind(elem0), BmJsonKind::Object);

        bm_json_free(parsed);
        bm_str_release(text);

        // SHA-256("abc")
        let abc = bm_bytes_from_raw(b"abc".as_ptr(), 3);
        let sha = bm_crypto_sha256_hex(abc);
        assert_eq!(
            str_to_rust(sha),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        bm_str_release(sha);
        bm_bytes_release(abc);

        // HMAC-SHA256("key", "The quick brown fox jumps over the lazy dog")
        let key = bm_bytes_from_raw(b"key".as_ptr(), 3);
        let msg = b"The quick brown fox jumps over the lazy dog";
        let msg_b = bm_bytes_from_raw(msg.as_ptr(), msg.len() as u64);
        let mac = bm_crypto_hmac_sha256_hex(key, msg_b);
        assert_eq!(
            str_to_rust(mac),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        bm_str_release(mac);
        bm_bytes_release(key);
        bm_bytes_release(msg_b);

        // Argon2 hash & verify
        let pwd = cstr_bm("correct horse battery staple");
        let bad = cstr_bm("wrong password");
        let hash = bm_crypto_argon2_hash(pwd);
        assert!(bm_crypto_argon2_verify(pwd, hash));
        assert!(!bm_crypto_argon2_verify(bad, hash));
        bm_str_release(hash);
        bm_str_release(pwd);
        bm_str_release(bad);
    }
}

#[test]
fn fs_env_cli_proc() {
    unsafe {
        let dir = format!("/tmp/bm_rt_test_{}", std::process::id());
        let file = format!("{}/hello.txt", dir);
        let p = cstr_bm(&file);
        let content = cstr_bm("bitmunk runtime ok");
        let mut err = BmStr::empty();
        assert!(bm_fs_write_str(p, content, &mut err));
        assert!(bm_fs_exists(p));
        let mut read_back = BmStr::empty();
        assert!(bm_fs_read_to_str(p, &mut read_back, &mut err));
        assert_eq!(str_to_rust(read_back), "bitmunk runtime ok");
        bm_str_release(read_back);
        let _ = std::fs::remove_dir_all(&dir);

        let mut env_v = BmStr::empty();
        assert!(bm_env_get(cstr_bm("PATH"), &mut env_v));
        assert!(!str_to_rust(env_v).is_empty());
        bm_str_release(env_v);

        let cli = bm_cli_args();
        assert!(bm_list_len(cli) >= 1);
        bm_list_release(cli);

        let mut args = bm_list_new(std::mem::size_of::<BmStr>());
        let a1 = cstr_bm("-c");
        let a2 = cstr_bm("printf ok_proc");
        bm_list_push(&mut args, &a1 as *const BmStr as *const c_void);
        bm_list_push(&mut args, &a2 as *const BmStr as *const c_void);
        let mut out = BmStr::empty();
        let mut eout = BmStr::empty();
        let mut code = -1i32;
        assert!(bm_proc_run(cstr_bm("/bin/sh"), args, &mut out, &mut eout, &mut code, &mut err));
        assert_eq!(code, 0);
        assert_eq!(str_to_rust(out), "ok_proc");
        bm_str_release(out);
        bm_str_release(eout);
        bm_str_release(a1);
        bm_str_release(a2);
        bm_list_release(args);
    }
}

#[test]
fn structured_concurrency_and_channel() {
    unsafe extern "C" fn add_ten(env: *mut c_void, out: *mut c_void) {
        let v = unsafe { *(env as *const i64) };
        unsafe { *(out as *mut i64) = v + 10 };
    }
    unsafe extern "C" fn slow_task(_env: *mut c_void, _out: *mut c_void) {
        std::thread::sleep(Duration::from_millis(200));
    }

    unsafe {
        let mut inputs = [1i64, 2, 3, 4];
        let mut results = [0i64; 4];
        let mut tasks: Vec<BmParTask> = (0..4)
            .map(|i| BmParTask {
                r#fn: Some(add_ten),
                env: (&mut inputs[i]) as *mut i64 as *mut c_void,
                out_result: (&mut results[i]) as *mut i64 as *mut c_void,
            })
            .collect();
        let mut err = BmStr::empty();
        assert!(bm_par_run(tasks.as_mut_ptr(), 4, BmDuration { nanos: 2_000_000_000 }, &mut err));
        assert_eq!(results, [11, 12, 13, 14]);

        // Timeout check
        let mut st = [BmParTask {
            r#fn: Some(slow_task),
            env: std::ptr::null_mut(),
            out_result: std::ptr::null_mut(),
        }];
        assert!(!bm_par_run(st.as_mut_ptr(), 1, BmDuration { nanos: 30_000_000 }, &mut err));
        assert!(str_to_rust(err).contains("timed out"));
        bm_str_release(err);

        // par_map with concurrency bound
        struct MapEnv {
            active: AtomicUsize,
            max_active: AtomicUsize,
        }
        unsafe extern "C" fn map_cb(item: *const c_void, env: *mut c_void, out: *mut c_void) {
            let e = unsafe { &*(env as *const MapEnv) };
            let cur = e.active.fetch_add(1, Ordering::SeqCst) + 1;
            e.max_active.fetch_max(cur, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(25));
            let v = unsafe { *(item as *const i64) };
            unsafe { *(out as *mut i64) = v * v };
            e.active.fetch_sub(1, Ordering::SeqCst);
        }
        let env = MapEnv {
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
        };
        let items: [i64; 6] = [1, 2, 3, 4, 5, 6];
        let mut out_arr = [0i64; 6];
        assert!(bm_par_map_run(
            items.as_ptr() as *const c_void,
            6,
            std::mem::size_of::<i64>(),
            out_arr.as_mut_ptr() as *mut c_void,
            std::mem::size_of::<i64>(),
            2,
            BmDuration { nanos: 5_000_000_000 },
            Some(map_cb),
            (&env as *const MapEnv) as *mut c_void,
            &mut err,
        ));
        assert_eq!(out_arr, [1, 4, 9, 16, 25, 36]);
        assert!(env.max_active.load(Ordering::SeqCst) <= 2);

        // race: second task finishes immediately
        unsafe extern "C" fn fast_task(_env: *mut c_void, _out: *mut c_void) {}
        let mut race_tasks = [
            BmParTask { r#fn: Some(slow_task), env: std::ptr::null_mut(), out_result: std::ptr::null_mut() },
            BmParTask { r#fn: Some(fast_task), env: std::ptr::null_mut(), out_result: std::ptr::null_mut() },
        ];
        let mut winner = 999u64;
        assert!(bm_race_run(race_tasks.as_mut_ptr(), 2, BmDuration { nanos: 2_000_000_000 }, &mut winner, &mut err));
        assert_eq!(winner, 1);

        // Channel send/recv/close across threads
        let ch = bm_channel_new(std::mem::size_of::<i64>(), 2);
        let ch_send = bm_channel_retain(ch) as usize;
        let producer = std::thread::spawn(move || {
            let c = ch_send as *mut BmChannel;
            for i in 1i64..=5 {
                assert!(bm_channel_send(c, &i as *const i64 as *const c_void));
            }
            bm_channel_close(c);
            bm_channel_release(c);
        });
        let mut got = Vec::new();
        let mut v = 0i64;
        while bm_channel_recv(ch, &mut v as *mut i64 as *mut c_void) {
            got.push(v);
        }
        producer.join().unwrap();
        assert_eq!(got, vec![1, 2, 3, 4, 5]);
        bm_channel_release(ch);
    }
}

#[test]
fn http_serve_once_get_and_post() {
    unsafe extern "C" fn echo_handler(
        method: BmStr,
        path: BmStr,
        body: BmStr,
        _ctx: *mut c_void,
    ) -> BmStr {
        let resp = format!("{} {} {}", method.to_owned_string(), path.to_owned_string(), body.to_owned_string());
        BmStr::from_rust_str(&resp)
    }

    // Find free ephemeral port
    let port_get = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let srv_get = std::thread::spawn(move || unsafe {
        let mut err = BmStr::empty();
        assert!(bm_http_serve_once(port_get, Some(echo_handler), std::ptr::null_mut(), &mut err));
    });
    std::thread::sleep(Duration::from_millis(50));

    unsafe {
        let mut status = 0i32;
        let mut body = BmStr::empty();
        let mut err = BmStr::empty();
        let url = cstr_bm(&format!("http://127.0.0.1:{}/ping", port_get));
        assert!(bm_http_get(url, &mut status, &mut body, &mut err));
        assert_eq!(status, 200);
        assert_eq!(str_to_rust(body).trim(), "GET /ping");
        bm_str_release(url);
        bm_str_release(body);
    }
    srv_get.join().unwrap();

    // POST JSON
    let port_post = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let srv_post = std::thread::spawn(move || unsafe {
        let mut err = BmStr::empty();
        assert!(bm_http_serve_once(port_post, Some(echo_handler), std::ptr::null_mut(), &mut err));
    });
    std::thread::sleep(Duration::from_millis(50));

    unsafe {
        let mut headers = bm_map_new(std::mem::size_of::<BmStr>());
        let hv = cstr_bm("1");
        bm_map_insert(&mut headers, cstr_bm("X-Test"), &hv as *const BmStr as *const c_void);
        let mut status = 0i32;
        let mut body = BmStr::empty();
        let mut err = BmStr::empty();
        let url = cstr_bm(&format!("http://127.0.0.1:{}/submit", port_post));
        let payload = cstr_bm(r#"{"a":1}"#);
        assert!(bm_http_post_json(url, payload, headers, &mut status, &mut body, &mut err));
        assert_eq!(status, 200);
        assert_eq!(str_to_rust(body), r#"POST /submit {"a":1}"#);
        bm_str_release(url);
        bm_str_release(payload);
        bm_str_release(body);
        bm_str_release(hv);
        bm_map_release(headers);
    }
    srv_post.join().unwrap();
}

#[test]
fn http_serve_concurrent_get_post_and_custom_response() {
    unsafe extern "C" fn router_handler(
        method: BmStr,
        path: BmStr,
        body: BmStr,
        _ctx: *mut c_void,
    ) -> BmStr {
        let m = method.to_owned_string();
        let p = path.to_owned_string();
        let b = body.to_owned_string();
        let resp = if p.starts_with("/custom") {
            format!(
                "HTTP/1.1 201 Created\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<h1>{} {}</h1>",
                m, p
            )
        } else {
            format!("{{\"method\":\"{}\",\"path\":\"{}\",\"body\":\"{}\"}}", m, p, b)
        };
        BmStr::from_rust_str(&resp)
    }

    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let _srv = std::thread::spawn(move || unsafe {
        let host = cstr_bm("127.0.0.1");
        let mut err = BmStr::empty();
        let _ = bm_http_serve(host, port, Some(router_handler), std::ptr::null_mut(), &mut err);
    });
    std::thread::sleep(Duration::from_millis(80));

    let t1 = std::thread::spawn(move || unsafe {
        let mut status = 0i32;
        let mut body = BmStr::empty();
        let mut err = BmStr::empty();
        let url = cstr_bm(&format!("http://127.0.0.1:{}/items?q=bitmunk", port));
        assert!(bm_http_get(url, &mut status, &mut body, &mut err));
        assert_eq!(status, 200);
        let text = str_to_rust(body);
        assert!(text.contains("/items?q=bitmunk"));
        bm_str_release(url);
        bm_str_release(body);
    });

    let t2 = std::thread::spawn(move || unsafe {
        let mut status = 0i32;
        let mut body = BmStr::empty();
        let mut err = BmStr::empty();
        let url = cstr_bm(&format!("http://127.0.0.1:{}/custom", port));
        assert!(bm_http_get(url, &mut status, &mut body, &mut err));
        assert_eq!(status, 201);
        assert_eq!(str_to_rust(body), "<h1>GET /custom</h1>");
        bm_str_release(url);
        bm_str_release(body);
    });

    let t3 = std::thread::spawn(move || unsafe {
        let headers = bm_map_new(std::mem::size_of::<BmStr>());
        let mut status = 0i32;
        let mut body = BmStr::empty();
        let mut err = BmStr::empty();
        let url = cstr_bm(&format!("http://127.0.0.1:{}/submit", port));
        let payload = cstr_bm("hello");
        assert!(bm_http_post_json(url, payload, headers, &mut status, &mut body, &mut err));
        assert_eq!(status, 200);
        let text = str_to_rust(body);
        assert!(text.contains("\"method\":\"POST\""));
        assert!(text.contains("\"body\":\"hello\""));
        bm_str_release(url);
        bm_str_release(payload);
        bm_str_release(body);
        bm_map_release(headers);
    });

    t1.join().unwrap();
    t2.join().unwrap();
    t3.join().unwrap();
}

#[test]
fn liveness_delta_merge_and_sigusr1() {
    let dir = format!("/tmp/bm_live_test_{}", std::process::id());
    let path = format!("{}/.bitmunk/liveness.json", dir);
    let _ = std::fs::remove_dir_all(&dir);

    // Leak small static-lifetime buffers so atexit flush at test binary exit is always safe.
    let fn_name = Box::leak(Box::new(CString::new("compute").unwrap()));
    let br_name = Box::leak(Box::new(CString::new("branch:compute:if_1").unwrap()));
    let file = Box::leak(Box::new(CString::new("src/main.bm").unwrap()));
    let sites = Box::leak(vec![
        BmCovSite { id: 1, fn_name: fn_name.as_ptr(), file: file.as_ptr(), line: 10 },
        BmCovSite { id: 2, fn_name: br_name.as_ptr(), file: file.as_ptr(), line: 12 },
    ].into_boxed_slice());
    let counters = Box::leak(vec![AtomicU64::new(3), AtomicU64::new(1)].into_boxed_slice());
    let path_c = CString::new(path.clone()).unwrap();

    unsafe {
        // Test run
        bm_liveness_init(path_c.as_ptr(), sites.as_ptr(), counters.as_mut_ptr(), 2, 1);
        bm_liveness_flush();
        // Second flush without change must NOT double-count
        bm_liveness_flush();
        // Increment counter and send SIGUSR1
        counters[0].fetch_add(2, Ordering::Relaxed);
        libc::raise(libc::SIGUSR1);
    }

    // Wait briefly for SIGUSR1 watcher thread to flush
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut flushed_ok = false;
    while std::time::Instant::now() < deadline {
        if let Ok(txt) = std::fs::read_to_string(&path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                if v["sites"]["compute@src/main.bm:10"]["test_calls"].as_u64() == Some(5) {
                    flushed_ok = true;
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(flushed_ok, "SIGUSR1 flush did not update test_calls to 5");

    // Runtime run merges into runtime_calls without clobbering test_calls
    let rt_counters = Box::leak(vec![AtomicU64::new(7), AtomicU64::new(4)].into_boxed_slice());
    unsafe {
        bm_liveness_init(path_c.as_ptr(), sites.as_ptr(), rt_counters.as_mut_ptr(), 2, 0);
        bm_liveness_flush();
    }
    let data: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let s0 = &data["sites"]["compute@src/main.bm:10"];
    let s1 = &data["sites"]["branch:compute:if_1@src/main.bm:12"];
    assert_eq!(s0["kind"].as_str(), Some("fn"));
    assert_eq!(s0["test_calls"].as_u64(), Some(5));
    assert_eq!(s0["runtime_calls"].as_u64(), Some(7));
    assert_eq!(s1["kind"].as_str(), Some("branch"));
    assert_eq!(s1["test_calls"].as_u64(), Some(1));
    assert_eq!(s1["runtime_calls"].as_u64(), Some(4));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fs_dir_meta_env_cwd_proc_inherit_and_json_keys() {
    unsafe {
        let base = format!("/tmp/bm_rt_ext_test_{}", std::process::id());
        let _ = std::fs::remove_dir_all(&base);
        let sub = format!("{}/subdir", base);
        let f_b = format!("{}/b.txt", base);
        let f_a = format!("{}/a.txt", base);
        let mut err = BmStr::empty();

        assert!(bm_fs_mkdir_all(cstr_bm(&sub), &mut err));
        assert!(bm_fs_write_str(cstr_bm(&f_b), cstr_bm("beta"), &mut err));
        assert!(bm_fs_write_str(cstr_bm(&f_a), cstr_bm("alpha"), &mut err));

        assert!(bm_fs_is_dir(cstr_bm(&base)));
        assert!(bm_fs_is_dir(cstr_bm(&sub)));
        assert!(!bm_fs_is_dir(cstr_bm(&f_a)));
        assert!(!bm_fs_is_dir(cstr_bm(&format!("{}/missing", base))));

        // bm_fs_read_dir returns sorted entry names
        let mut entries: *mut BmList = std::ptr::null_mut();
        assert!(bm_fs_read_dir(cstr_bm(&base), &mut entries, &mut err));
        assert!(!entries.is_null());
        assert_eq!(bm_list_len(entries), 3);
        let mut names = Vec::new();
        for i in 0..bm_list_len(entries) {
            let mut s = BmStr::empty();
            assert!(bm_list_get(entries, i, &mut s as *mut BmStr as *mut c_void));
            names.push(str_to_rust(s));
        }
        assert_eq!(names, vec!["a.txt", "b.txt", "subdir"]);
        bm_list_release(entries);

        // bm_fs_read_dir error on missing dir
        let mut missing_entries: *mut BmList = std::ptr::null_mut();
        assert!(!bm_fs_read_dir(cstr_bm(&format!("{}/nope", base)), &mut missing_entries, &mut err));
        assert!(!str_to_rust(err).is_empty());
        bm_str_release(err);
        err = BmStr::empty();

        // bm_fs_mtime_ms
        assert!(bm_fs_mtime_ms(cstr_bm(&f_a)) > 0);
        assert_eq!(bm_fs_mtime_ms(cstr_bm(&format!("{}/nope", base))), 0);

        // bm_fs_canonicalize
        let mut canon = BmStr::empty();
        assert!(bm_fs_canonicalize(cstr_bm(&format!("{}/subdir/..", base)), &mut canon, &mut err));
        assert!(str_to_rust(canon).ends_with(&format!("bm_rt_ext_test_{}", std::process::id())));
        bm_str_release(canon);

        // bm_fs_remove_file
        assert!(bm_fs_remove_file(cstr_bm(&f_b), &mut err));
        assert!(!bm_fs_exists(cstr_bm(&f_b)));
        assert!(!bm_fs_remove_file(cstr_bm(&f_b), &mut err));
        bm_str_release(err);
        err = BmStr::empty();

        let _ = std::fs::remove_dir_all(&base);

        // bm_env_cwd
        let cwd = bm_env_cwd();
        assert!(!str_to_rust(cwd).is_empty());
        bm_str_release(cwd);

        // bm_proc_exec_inherit (exit 0 and exit 7)
        let mut args0 = bm_list_new(std::mem::size_of::<BmStr>());
        let sh_c = cstr_bm("-c");
        let sh_ok = cstr_bm("exit 0");
        bm_list_push(&mut args0, &sh_c as *const BmStr as *const c_void);
        bm_list_push(&mut args0, &sh_ok as *const BmStr as *const c_void);
        let mut code: i64 = -1;
        assert!(bm_proc_exec_inherit(cstr_bm("/bin/sh"), args0, &mut code, &mut err));
        assert_eq!(code, 0);
        bm_list_release(args0);

        let mut args7 = bm_list_new(std::mem::size_of::<BmStr>());
        let sh_7 = cstr_bm("exit 7");
        bm_list_push(&mut args7, &sh_c as *const BmStr as *const c_void);
        bm_list_push(&mut args7, &sh_7 as *const BmStr as *const c_void);
        assert!(bm_proc_exec_inherit(cstr_bm("/bin/sh"), args7, &mut code, &mut err));
        assert_eq!(code, 7);
        bm_list_release(args7);

        // spawn failure returns false
        let empty_args = bm_list_new(std::mem::size_of::<BmStr>());
        assert!(!bm_proc_exec_inherit(
            cstr_bm("/nonexistent/bitmunk_proc_binary_xyz"),
            empty_args,
            &mut code,
            &mut err
        ));
        assert!(!str_to_rust(err).is_empty());
        bm_str_release(err);
        err = BmStr::empty();
        bm_list_release(empty_args);

        // bm_json_obj_keys (sorted keys for object, empty list for non-object/null)
        let j = bm_json_parse(cstr_bm(r#"{"z":1,"a":2,"m":3}"#), &mut err);
        assert!(!j.is_null());
        let keys = bm_json_obj_keys(j);
        assert_eq!(bm_list_len(keys), 3);
        let mut got_keys = Vec::new();
        for i in 0..bm_list_len(keys) {
            let mut k = BmStr::empty();
            assert!(bm_list_get(keys, i, &mut k as *mut BmStr as *mut c_void));
            got_keys.push(str_to_rust(k));
        }
        assert_eq!(got_keys, vec!["a", "m", "z"]);
        bm_list_release(keys);
        bm_json_free(j);

        let arr = bm_json_arr_new();
        let arr_keys = bm_json_obj_keys(arr);
        assert_eq!(bm_list_len(arr_keys), 0);
        bm_list_release(arr_keys);
        bm_json_free(arr);

        let null_keys = bm_json_obj_keys(std::ptr::null());
        assert_eq!(bm_list_len(null_keys), 0);
        bm_list_release(null_keys);
    }
}

