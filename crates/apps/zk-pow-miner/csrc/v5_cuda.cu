#include "v5_cuda.h"

#include <cuda_runtime.h>

#include <algorithm>
#include <climits>
#include <cstring>
#include <new>

// Set to 0 to build the original warp-spread kernel with the direct MDS
// evaluation; 1 (the default) builds the register-resident kernel with the
// cyclic-convolution MDS from nockchain-math's own Tip5 reference.
#ifndef ZK_POW_V5_FAST_MDS
#define ZK_POW_V5_FAST_MDS 1
#endif

namespace {

constexpr uint64_t kPrime = 0xffffffff00000001ULL;
constexpr uint64_t kMontOne = 0x00000000ffffffffULL;
constexpr uint64_t kR2 = 0xfffffffe00000001ULL;
constexpr int kStateSize = 16;
constexpr int kRate = 10;
constexpr int kRounds = 7;

__constant__ uint8_t kLookupTable[256] = {
    0,   7,   26,  63,  124, 215, 85,  254, 214, 228, 45,  185, 140, 173, 33,  240,
    29,  177, 176, 32,  8,   110, 87,  202, 204, 99,  150, 106, 230, 14,  235, 128,
    213, 239, 212, 138, 23,  130, 208, 6,   44,  71,  93,  116, 146, 189, 251, 81,
    199, 97,  38,  28,  73,  179, 95,  84,  152, 48,  35,  119, 49,  88,  242, 3,
    148, 169, 72,  120, 62,  161, 166, 83,  175, 191, 137, 19,  100, 129, 112, 55,
    221, 102, 218, 61,  151, 237, 68,  164, 17,  147, 46,  234, 203, 216, 22,  141,
    65,  57,  123, 12,  244, 54,  219, 231, 96,  77,  180, 154, 5,   253, 133, 165,
    98,  195, 205, 134, 245, 30,  9,   188, 59,  142, 186, 197, 181, 144, 92,  31,
    224, 163, 111, 74,  58,  69,  113, 196, 67,  246, 225, 10,  121, 50,  60,  157,
    90,  122, 2,   250, 101, 75,  178, 159, 24,  36,  201, 11,  243, 132, 198, 190,
    114, 233, 39,  52,  21,  209, 108, 238, 91,  187, 18,  104, 194, 37,  153, 34,
    200, 143, 126, 155, 236, 118, 64,  80,  172, 89,  94,  193, 135, 183, 86,  107,
    252, 13,  167, 206, 136, 220, 207, 103, 171, 160, 76,  182, 227, 217, 158, 56,
    174, 4,   66,  109, 139, 162, 184, 211, 249, 47,  125, 232, 117, 43,  16,  42,
    127, 20,  241, 25,  149, 105, 156, 51,  53,  168, 145, 247, 223, 79,  78,  226,
    15,  222, 82,  115, 70,  210, 27,  41,  1,   170, 40,  131, 192, 229, 248, 255,
};

#if !ZK_POW_V5_FAST_MDS
__constant__ uint16_t kMdsFirstColumn[kStateSize] = {
    61402, 1108,  28750, 33823, 7454,  43244, 53865, 12034,
    56951, 27521, 41351, 40901, 12021, 59689, 26798, 17845,
};
#endif  // !ZK_POW_V5_FAST_MDS

__constant__ uint64_t kRoundConstants[kRounds][kStateSize] = {
    {6813007285744613222ULL, 9538108458283805344ULL, 8266796718228611711ULL,
     10279833152781686635ULL, 16136178252164695712ULL, 11678500968092896548ULL,
     18177224533631314584ULL, 8519208882353197867ULL, 15278933395031186751ULL,
     5605030382266121712ULL, 3266079902019342405ULL, 16977155338689078860ULL,
     575533378161618286ULL, 14008024146379968822ULL, 16952256074650551489ULL,
     10699818153468018415ULL},
    {16274322239097854776ULL, 16277174423203830480ULL, 15551543598572731978ULL,
     17734447432847017984ULL, 10634644696612177250ULL, 14223629804877666866ULL,
     9951585614956111842ULL, 13410522825507264153ULL, 15504271780310363158ULL,
     15788426030062030790ULL, 7247426745733321025ULL, 15545848059337170693ULL,
     7257327654080199927ULL, 2632620606461733813ULL, 5468949404670321892ULL,
     3408181798280532022ULL},
    {6407521478186447124ULL, 10532483258532500040ULL, 9962573180077511189ULL,
     14997058441937336819ULL, 8347291381276979462ULL, 1834710304424753372ULL,
     8919127106750279878ULL, 17952692726686580444ULL, 10425759383842794244ULL,
     3571063091305112274ULL, 11196674225031209104ULL, 17831978239644188755ULL,
     7386054759687923415ULL, 49233562557975441ULL, 15763370708992892484ULL,
     7042466268943341941ULL},
    {14925546578125121441ULL, 5737865664192390903ULL, 6112071640890712275ULL,
     7093386846491465789ULL, 12933769084390453308ULL, 840431699266909703ULL,
     2593502341286518015ULL, 805532971224672190ULL, 662776811092263083ULL,
     1082592850076858062ULL, 2260713232066289719ULL, 18161814497919979745ULL,
     11436170062534698819ULL, 9156670326168191466ULL, 13690674722453603930ULL,
     16450526946025880915ULL},
    {3443037901035637703ULL, 13512956751884108002ULL, 12765464435334038877ULL,
     16857582347068713433ULL, 4403818324750733470ULL, 16327824648413653612ULL,
     9624633671524957693ULL, 11798148227002487001ULL, 4806282851616964758ULL,
     13789375745913111929ULL, 8048230392833675591ULL, 15394445679479006170ULL,
     5381819560221452561ULL, 4546720664034456941ULL, 17286163612312122987ULL,
     16936562784938244714ULL},
    {11067749825657848638ULL, 5556080822347806028ULL, 3866118074743041663ULL,
     2201009632364155631ULL, 10808969316669713964ULL, 9312983943061336112ULL,
     17369380183573126906ULL, 12953586427039891533ULL, 16564382082196301935ULL,
     6117018641086235131ULL, 2379948990303454544ULL, 9900641007991965131ULL,
     14289331750432136160ULL, 12105488135916678431ULL, 14113550218116986428ULL,
     13441194625000926086ULL},
    {8346758232352358445ULL, 13109503806329090541ULL, 16233458644157342064ULL,
     3717000905522992223ULL, 4028024080310608291ULL, 16928904978228437531ULL,
     486523272751840851ULL, 17746229827600458028ULL, 4231774801891550196ULL,
     11401341037617516726ULL, 12004481761165906799ULL, 1880237553532135241ULL,
     7506757868197934780ULL, 1656439004520781315ULL, 7739084580576441604ULL,
     17945328382079677663ULL},
};

__device__ __forceinline__ uint64_t field_add(uint64_t left, uint64_t right) {
  const uint64_t complement = kPrime - right;
  uint64_t result = left - complement;
  if (left < complement) {
    result -= 0xffffffffULL;
  }
  return result;
}

__device__ __forceinline__ uint64_t mont_mul(uint64_t left, uint64_t right) {
  const uint64_t low = left * right;
  const uint64_t high = __umul64hi(left, right);
  const uint64_t x1 = low >> 32;
  const uint64_t sum = (low & 0xffffffffULL) + x1;
  const uint64_t c_low = sum << 32;
  const uint64_t d = (sum >> 32) == 0
                         ? c_low - x1
                         : c_low + (0xffffffffULL - x1);
  return high >= d ? high - d : (kPrime - d) + high;
}

__device__ __forceinline__ uint64_t montify(uint64_t value) {
  return mont_mul(value, kR2);
}

__device__ __forceinline__ uint64_t demontify(uint64_t value) {
  return mont_mul(value, 1);
}

#if !ZK_POW_V5_FAST_MDS
__device__ __forceinline__ uint64_t reduce_small_u128(uint64_t low,
                                                       uint64_t high) {
  const uint64_t folded = high * 0xffffffffULL;
  uint64_t result = low + folded;
  if (result < low) {
    result += 0xffffffffULL;
  }
  if (result >= kPrime) {
    result -= kPrime;
  }
  return result;
}

#endif  // !ZK_POW_V5_FAST_MDS

__device__ __forceinline__ uint64_t lookup_sbox(uint64_t value,
                                                const uint8_t *table) {
  uint64_t result = 0;
#pragma unroll
  for (int byte = 0; byte < 8; ++byte) {
    result |= static_cast<uint64_t>(table[(value >> (byte * 8)) & 0xff])
              << (byte * 8);
  }
  return result;
}

__device__ __forceinline__ uint64_t pow7(uint64_t value) {
  const uint64_t square = mont_mul(value, value);
  const uint64_t fourth = mont_mul(square, square);
  return mont_mul(value, mont_mul(square, fourth));
}

#if !ZK_POW_V5_FAST_MDS
__device__ __forceinline__ uint64_t subgroup_shuffle(uint32_t mask,
                                                      uint64_t value,
                                                      int source_lane) {
  return __shfl_sync(mask, value, source_lane, kStateSize);
}

__device__ __forceinline__ uint64_t permute(uint64_t state, int lane,
                                             uint32_t mask,
                                             const uint8_t *lookup) {
#pragma unroll
  for (int round = 0; round < kRounds; ++round) {
    const uint64_t nonlinear = lane < 4 ? lookup_sbox(state, lookup) : pow7(state);
    uint64_t low = 0;
    uint64_t high = 0;
#pragma unroll
    for (int input_lane = 0; input_lane < kStateSize; ++input_lane) {
      const uint64_t input = subgroup_shuffle(mask, nonlinear, input_lane);
      const uint64_t coefficient =
          kMdsFirstColumn[(lane + kStateSize - input_lane) & 15];
      const uint64_t product_low = input * coefficient;
      const uint64_t product_high = __umul64hi(input, coefficient);
      const uint64_t previous = low;
      low += product_low;
      high += product_high + static_cast<uint64_t>(low < previous);
    }
    state = field_add(reduce_small_u128(low, high),
                      kRoundConstants[round][lane]);
  }
  return state;
}

__device__ __forceinline__ uint64_t pair_hash(uint64_t left,
                                               uint64_t right,
                                               int lane, uint32_t mask,
                                               const uint8_t *lookup) {
  const int source_lane = lane >= 5 && lane < 10 ? lane - 5 : 0;
  const uint64_t right_limb =
      subgroup_shuffle(mask, right, source_lane);
  uint64_t state = 0;
  if (lane < 5) {
    state = left;
  } else if (lane < 10) {
    state = right_limb;
  } else {
    state = kMontOne;
  }
  return permute(state, lane, mask, lookup);
}

#endif  // !ZK_POW_V5_FAST_MDS

__device__ __forceinline__ uint64_t nonce_limb(const uint64_t start[5],
                                                uint64_t increment,
                                                int requested_limb) {
  uint64_t value = 0;
  uint64_t carry = increment;
#pragma unroll
  for (int limb = 0; limb < 5; ++limb) {
    uint64_t next;
    if (carry == 0) {
      next = start[limb];
    } else if (limb == 0) {
      if (start[limb] >= kPrime - carry) {
        next = start[limb] - (kPrime - carry);
        carry = 1;
      } else {
        next = start[limb] + carry;
        carry = 0;
      }
    } else if (start[limb] == kPrime - 1) {
      next = 0;
      carry = 1;
    } else {
      next = start[limb] + 1;
      carry = 0;
    }
    if (limb == requested_limb) {
      value = next;
    }
  }
  return value;
}

#if !ZK_POW_V5_FAST_MDS
__device__ __forceinline__ void absorb_word(uint64_t &state, uint64_t word,
                                             int &position, int lane,
                                             uint32_t mask,
                                             const uint8_t *lookup) {
  if (lane == position) {
    state = word;
  }
  ++position;
  if (position == kRate) {
    state = permute(state, lane, mask, lookup);
    position = 0;
  }
}

__device__ __forceinline__ uint64_t v5_digest_limb(
    const ZkPowV5Job *job, const uint64_t start_nonce[5], uint64_t increment,
    int lane, uint32_t mask, const uint8_t *lookup) {
  const uint64_t nonce = lane < 5 ? nonce_limb(start_nonce, increment, lane) : 0;

  const int nonce_source = lane >= 5 && lane < 10 ? lane - 5 : 0;
  const uint64_t shuffled_nonce =
      subgroup_shuffle(mask, montify(nonce), nonce_source);
  uint64_t rng_state = 0;
  if (lane < 5) {
    rng_state = montify(job->commitment[lane]);
  } else if (lane < 10) {
    rng_state = shuffled_nonce;
  }
  rng_state = permute(rng_state, lane, mask, lookup);
  if (lane < kRate) {
    rng_state = lane == 0 ? kMontOne : 0;
  }
  rng_state = permute(rng_state, lane, mask, lookup);

  uint64_t leaves[4] = {0, 0, 0, 0};
  uint32_t produced = 0;
  while (produced < job->pow_len) {
    const uint32_t remaining = job->pow_len - produced;
    const int count =
        static_cast<int>(remaining < kRate ? remaining : kRate);
    const uint64_t output = lane < count ? demontify(rng_state) : 0;
#pragma unroll
    for (int index = 0; index < kRate; ++index) {
      if (index < count) {
        const uint32_t leaf_index = produced + index;
        const uint64_t word = subgroup_shuffle(mask, output, index);
        if (lane == static_cast<int>(leaf_index & 15)) {
          leaves[leaf_index >> 4] = word;
        }
      }
    }
    produced += count;
    rng_state = permute(rng_state, lane, mask, lookup);
  }

  uint64_t product_state = 0;
  int position = 0;
  absorb_word(product_state, montify(static_cast<uint64_t>(job->pow_len) + 1),
              position, lane, mask, lookup);
  for (uint32_t remaining = job->pow_len; remaining > 0; --remaining) {
    const uint32_t leaf_index = remaining - 1;
    const uint64_t local_word = leaves[leaf_index >> 4];
    const uint64_t word =
        subgroup_shuffle(mask, local_word, leaf_index & 15);
    absorb_word(product_state, montify(word), position, lane, mask, lookup);
  }

  absorb_word(product_state, 0, position, lane, mask, lookup);
  for (uint32_t index = 0; index < job->pow_len; ++index) {
    absorb_word(product_state, 0, position, lane, mask, lookup);
    absorb_word(product_state, kMontOne, position, lane, mask, lookup);
  }
  if (lane < kRate && lane >= position) {
    product_state = lane == position ? kMontOne : 0;
  }
  product_state = permute(product_state, lane, mask, lookup);

  uint64_t state = pair_hash(
      lane < 5 ? montify(job->length_hash[lane]) : 0, product_state, lane,
      mask, lookup);
  state = pair_hash(lane < 5 ? montify(nonce) : 0, state, lane, mask, lookup);
  state = pair_hash(lane < 5 ? montify(job->commitment[lane]) : 0, state,
                    lane, mask, lookup);
  state = pair_hash(lane < 5 ? montify(job->puzzle_tag_hash[lane]) : 0, state,
                    lane, mask, lookup);

  const uint64_t object_hash = state;
  if (lane < 5) {
    state = object_hash;
  } else if (lane < kRate) {
    state = lane == 5 ? kMontOne : 0;
  } else {
    state = 0;
  }
  state = permute(state, lane, mask, lookup);

  state = pair_hash(lane < 5 ? montify(job->pow_tag_hash[lane]) : 0, state,
                    lane, mask, lookup);
  return lane < 5 ? demontify(state) : 0;
}

__device__ __forceinline__ bool digest_meets_target(uint64_t digest,
                                                     const ZkPowV5Job *job,
                                                     int lane, uint32_t mask) {
  int comparison = 0;
  for (int limb = 4; limb >= 0; --limb) {
    const uint64_t value = subgroup_shuffle(mask, digest, limb);
    if (lane == 0 && comparison == 0) {
      if (value < job->target[limb]) {
        comparison = -1;
      } else if (value > job->target[limb]) {
        comparison = 1;
      }
    }
  }
  return comparison <= 0;
}


#endif  // !ZK_POW_V5_FAST_MDS

#if ZK_POW_V5_FAST_MDS

// ---------------------------------------------------------------------------
// Faster mixing layer, one nonce per thread.
//
// The code above evaluates the MDS matrix directly: 16 full 64x64 multiplies
// per output lane per round, with the state spread over 16 threads, so each
// round also costs 16 warp shuffles per lane.
//
// nockchain-math's own Tip5 reference (crates/lib/nockchain-math/src/tip5/mod.rs,
// `mds_cyclomul_add`) instead splits the state into 32-bit halves and evaluates
// each half as a 16-point cyclic convolution by Karatsuba
// (`poly_mul_mod_x16_minus_1`). That needs about 90 small integer multiplies per
// round instead of 256 wide ones, and no modular multiply in the mixing layer at
// all. The convolution needs the whole state at once, so this path keeps all 16
// state elements in one thread's registers and the warp shuffles disappear too.
//
// Build with -DZK_POW_V5_FAST_MDS=0 to use the original path.
// ---------------------------------------------------------------------------

__device__ __forceinline__ void sbox_layer_state(uint64_t *s,
                                                  const uint8_t *lookup) {
#pragma unroll
  for (int i = 0; i < 4; ++i) s[i] = lookup_sbox(s[i], lookup);
#pragma unroll
  for (int i = 4; i < kStateSize; ++i) s[i] = pow7(s[i]);
}

typedef struct { int64_t re, im; } cplx;

__device__ __forceinline__ cplx cmul(cplx f, cplx g) {
    int64_t a = f.re * g.re;
    int64_t b = f.im * g.im;
    int64_t c = (f.re + f.im) * (g.re + g.im);
    cplx r; r.re = a - b; r.im = c - a - b; return r;
}
__device__ __forceinline__ cplx cadd(cplx a, cplx b) { cplx r; r.re = a.re + b.re; r.im = a.im + b.im; return r; }
__device__ __forceinline__ cplx csub3(cplx a, cplx b, cplx c) {
    cplx r; r.re = a.re - b.re - c.re; r.im = a.im - b.im - c.im; return r;
}

// f, g of length 2 -> product of length 3
__device__ __forceinline__ void int_karatsuba_1(const int64_t *f, const int64_t *g, int64_t *out) {
    int64_t a = f[0] * g[0];
    int64_t c = f[1] * g[1];
    int64_t b = (f[0] + f[1]) * (g[0] + g[1]) - a - c;
    out[0] = a; out[1] = b; out[2] = c;
}

// f, g of length 4 -> product of length 7
__device__ __forceinline__ void int_karatsuba_3(const int64_t *f, const int64_t *g, int64_t *out) {
    int64_t a0[2] = {f[2], f[3]}, a1[2] = {f[0], f[1]};
    int64_t b0[2] = {g[2], g[3]}, b1[2] = {g[0], g[1]};
    int64_t m0[3], m2[3], mid[3], m1[3];
    int64_t sa[2] = {a0[0] + a1[0], a0[1] + a1[1]};
    int64_t sb[2] = {b0[0] + b1[0], b0[1] + b1[1]};
    int_karatsuba_1(a0, b0, m0);
    int_karatsuba_1(a1, b1, m2);
    int_karatsuba_1(sa, sb, mid);
    #pragma unroll
    for (int i = 0; i < 3; i++) m1[i] = mid[i] - m0[i] - m2[i];
    out[0] = m2[0]; out[1] = m2[1]; out[2] = m2[2] + m1[0]; out[3] = m1[1];
    out[4] = m1[2] + m0[0]; out[5] = m0[1]; out[6] = m0[2];
}

__device__ __forceinline__ void poly_mul_x4_plus_1(const int64_t *f, const int64_t *g, int64_t *out) {
    int64_t p[7];
    int_karatsuba_3(f, g, p);
    out[0] = p[0] - p[4]; out[1] = p[1] - p[5]; out[2] = p[2] - p[6]; out[3] = p[3];
}

__device__ __forceinline__ void poly_mul_x4_minus_1(const int64_t *f, const int64_t *g, int64_t *out) {
    int64_t p[7];
    int_karatsuba_3(f, g, p);
    out[0] = p[0] + p[4]; out[1] = p[1] + p[5]; out[2] = p[2] + p[6]; out[3] = p[3];
}

__device__ __forceinline__ void poly_mul_x8_minus_1(const int64_t *f, const int64_t *g, int64_t *out) {
    int64_t fm[4], fp[4], gm[4], gp[4], p0[4], p1[4];
    #pragma unroll
    for (int i = 0; i < 4; i++) {
        fm[i] = f[i] - f[i + 4]; fp[i] = f[i] + f[i + 4];
        gm[i] = g[i] - g[i + 4]; gp[i] = g[i] + g[i + 4];
    }
    poly_mul_x4_plus_1(fm, gm, p0);
    poly_mul_x4_minus_1(fp, gp, p1);
    #pragma unroll
    for (int i = 0; i < 4; i++) {
        out[i] = (p0[i] + p1[i]) >> 1;
        out[i + 4] = (-p0[i] + p1[i]) >> 1;
    }
}

__device__ __forceinline__ void poly_mul_x8_plus_1(const int64_t *f, const int64_t *g, int64_t *out) {
    cplx cf[4], cg[4];
    #pragma unroll
    for (int i = 0; i < 4; i++) {
        cf[i].re = f[i]; cf[i].im = -f[i + 4];
        cg[i].re = g[i]; cg[i].im = -g[i + 4];
    }
    // complex_karatsuba_3
    cplx a0[2] = {cf[2], cf[3]}, a1[2] = {cf[0], cf[1]};
    cplx b0[2] = {cg[2], cg[3]}, b1[2] = {cg[0], cg[1]};
    cplx sa[2] = {cadd(a0[0], a1[0]), cadd(a0[1], a1[1])};
    cplx sb[2] = {cadd(b0[0], b1[0]), cadd(b0[1], b1[1])};
    cplx m0[3], m2[3], mid[3], m1[3], p[7];
    m0[0] = cmul(a0[0], b0[0]); m0[2] = cmul(a0[1], b0[1]);
    m0[1] = csub3(cmul(cadd(a0[0], a0[1]), cadd(b0[0], b0[1])), m0[0], m0[2]);
    m2[0] = cmul(a1[0], b1[0]); m2[2] = cmul(a1[1], b1[1]);
    m2[1] = csub3(cmul(cadd(a1[0], a1[1]), cadd(b1[0], b1[1])), m2[0], m2[2]);
    mid[0] = cmul(sa[0], sb[0]); mid[2] = cmul(sa[1], sb[1]);
    mid[1] = csub3(cmul(cadd(sa[0], sa[1]), cadd(sb[0], sb[1])), mid[0], mid[2]);
    #pragma unroll
    for (int i = 0; i < 3; i++) m1[i] = csub3(mid[i], m0[i], m2[i]);
    p[0] = m2[0]; p[1] = m2[1]; p[2] = cadd(m2[2], m1[0]); p[3] = m1[1];
    p[4] = cadd(m1[2], m0[0]); p[5] = m0[1]; p[6] = m0[2];
    out[0] = p[0].re + p[4].im;
    out[1] = p[1].re + p[5].im;
    out[2] = p[2].re + p[6].im;
    out[3] = p[3].re;
    out[4] = p[4].re - p[0].im;
    out[5] = p[5].re - p[1].im;
    out[6] = p[6].re - p[2].im;
    out[7] = -p[3].im;
}

// 16-point cyclic convolution of the constant MDS column with `g`.
__device__ __forceinline__ void cyclomul_mds(const int64_t *g, int64_t *out) {
    // kMdsFirstColumn[i] +/- kMdsFirstColumn[i + 8], folded at compile time.
    constexpr int64_t fa[8] = {118353, 28629, 70101, 74724, 19475, 102933, 80663, 29879};
    constexpr int64_t fs[8] = {4451, -26413, -12601, -7078, -4567, -16445, 27067, -5811};
    int64_t ga[8], gs[8], p0[8], p1[8];
    #pragma unroll
    for (int i = 0; i < 8; i++) {
        ga[i] = g[i] + g[i + 8];
        gs[i] = g[i] - g[i + 8];
    }
    poly_mul_x8_minus_1(fa, ga, p0);
    poly_mul_x8_plus_1(fs, gs, p1);
    #pragma unroll
    for (int i = 0; i < 8; i++) {
        out[i] = (p0[i] + p1[i]) >> 1;
        out[i + 8] = (p0[i] - p1[i]) >> 1;
    }
}

__device__ __forceinline__ void mds_add_state(uint64_t *s, const uint64_t *rc) {
    int64_t hi[kStateSize], lo[kStateSize], hr[kStateSize], lr[kStateSize];
    #pragma unroll
    for (int i = 0; i < kStateSize; i++) {
        hi[i] = (int64_t)(s[i] >> 32);
        lo[i] = (int64_t)(s[i] & 0xffffffffULL);
    }
    cyclomul_mds(hi, hr);
    cyclomul_mds(lo, lr);
    #pragma unroll
    for (int i = 0; i < kStateSize; i++) {
        uint64_t h = (uint64_t)hr[i];
        s[i] = field_add(rc[i] + (uint64_t)lr[i] + (h >> 32) * 0xffffffffULL, h << 32);
    }
}

__device__ __forceinline__ void permute_state(uint64_t *s,
                                               const uint8_t *lookup) {
#pragma unroll 1
  for (int round = 0; round < kRounds; ++round) {
    sbox_layer_state(s, lookup);
    mds_add_state(s, kRoundConstants[round]);
  }
}

__device__ __forceinline__ void nonce_add_device(const uint64_t start[5],
                                                  uint64_t increment,
                                                  uint64_t *out) {
#pragma unroll
  for (int limb = 0; limb < 5; ++limb) {
    out[limb] = nonce_limb(start, increment, limb);
  }
}

__device__ __forceinline__ void absorb_word_state(uint64_t *state,
                                                   uint64_t word,
                                                   int *position,
                                                   const uint8_t *lookup) {
  // Written with an unrolled compare so the sponge state stays in registers;
  // a run-time index would push the whole array into local memory.
#pragma unroll
  for (int lane = 0; lane < kRate; ++lane) {
    if (lane == *position) state[lane] = word;
  }
  ++(*position);
  if (*position == kRate) {
    permute_state(state, lookup);
    *position = 0;
  }
}

__device__ __forceinline__ void pair_hash_state(const uint64_t *left,
                                                 uint64_t *state,
                                                 const uint8_t *lookup) {
  uint64_t s[kStateSize];
#pragma unroll
  for (int i = 0; i < 5; ++i) s[i] = left[i];
#pragma unroll
  for (int i = 0; i < 5; ++i) s[5 + i] = state[i];
#pragma unroll
  for (int i = kRate; i < kStateSize; ++i) s[i] = kMontOne;
  permute_state(s, lookup);
#pragma unroll
  for (int i = 0; i < kStateSize; ++i) state[i] = s[i];
}

// The v5 digest of one nonce, with the whole state in this thread's registers.
// `leaves` points at this thread's 64-entry slice of shared memory.
__device__ __forceinline__ void v5_digest_state(const ZkPowV5Job *job,
                                                 const uint64_t *nonce,
                                                 uint64_t *digest,
                                                 uint64_t *leaves,
                                                 const uint8_t *lookup) {
  uint64_t rng[kStateSize];
#pragma unroll
  for (int i = 0; i < kStateSize; ++i) rng[i] = 0;
#pragma unroll
  for (int i = 0; i < 5; ++i) {
    rng[i] = montify(job->commitment[i]);
    rng[5 + i] = montify(nonce[i]);
  }
  permute_state(rng, lookup);
#pragma unroll
  for (int i = 0; i < kRate; ++i) rng[i] = (i == 0) ? kMontOne : 0;
  permute_state(rng, lookup);

  uint32_t produced = 0;
  while (produced < job->pow_len) {
    const uint32_t remaining = job->pow_len - produced;
    const int count = static_cast<int>(remaining < kRate ? remaining : kRate);
    // The original stores demontify(rng[i]) and absorbs montify(leaf) later;
    // those two cancel exactly, so the leaf is kept in Montgomery form.
    for (int i = 0; i < count; ++i) leaves[produced + i] = rng[i];
    produced += count;
    permute_state(rng, lookup);
  }

  uint64_t prod[kStateSize];
#pragma unroll
  for (int i = 0; i < kStateSize; ++i) prod[i] = 0;
  int position = 0;
  absorb_word_state(prod, montify(static_cast<uint64_t>(job->pow_len) + 1),
                    &position, lookup);
  for (uint32_t remaining = job->pow_len; remaining > 0; --remaining) {
    absorb_word_state(prod, leaves[remaining - 1], &position, lookup);
  }
  absorb_word_state(prod, 0, &position, lookup);
  for (uint32_t i = 0; i < job->pow_len; ++i) {
    absorb_word_state(prod, 0, &position, lookup);
    absorb_word_state(prod, kMontOne, &position, lookup);
  }
#pragma unroll
  for (int lane = 0; lane < kRate; ++lane) {
    if (lane >= position) prod[lane] = (lane == position) ? kMontOne : 0;
  }
  permute_state(prod, lookup);

  uint64_t left[5];
#pragma unroll
  for (int i = 0; i < 5; ++i) left[i] = montify(job->length_hash[i]);
  pair_hash_state(left, prod, lookup);
#pragma unroll
  for (int i = 0; i < 5; ++i) left[i] = montify(nonce[i]);
  pair_hash_state(left, prod, lookup);
#pragma unroll
  for (int i = 0; i < 5; ++i) left[i] = montify(job->commitment[i]);
  pair_hash_state(left, prod, lookup);
#pragma unroll
  for (int i = 0; i < 5; ++i) left[i] = montify(job->puzzle_tag_hash[i]);
  pair_hash_state(left, prod, lookup);

#pragma unroll
  for (int i = 5; i < kStateSize; ++i) prod[i] = (i == 5) ? kMontOne : 0;
  permute_state(prod, lookup);

#pragma unroll
  for (int i = 0; i < 5; ++i) left[i] = montify(job->pow_tag_hash[i]);
  pair_hash_state(left, prod, lookup);

#pragma unroll
  for (int i = 0; i < 5; ++i) digest[i] = demontify(prod[i]);
}

__device__ __forceinline__ bool digest_meets_target_state(
    const uint64_t *digest, const ZkPowV5Job *job) {
  for (int limb = 4; limb >= 0; --limb) {
    if (digest[limb] < job->target[limb]) return true;
    if (digest[limb] > job->target[limb]) return false;
  }
  return true;
}

// One nonce per thread: `threads_per_block` attempts per block, and each
// thread needs its own 64-word leaf buffer in shared memory.
constexpr uint32_t kThreadsPerAttempt = 1;
constexpr uint32_t kLeafSlotsPerThread = 64;
constexpr uint32_t kLookupBytes = 256;

__device__ __forceinline__ uint8_t *shared_lookup(uint64_t *base) {
  uint8_t *lookup = reinterpret_cast<uint8_t *>(base + blockDim.x * kLeafSlotsPerThread);
  for (uint32_t index = threadIdx.x; index < kLookupBytes; index += blockDim.x) {
    lookup[index] = kLookupTable[index];
  }
  __syncthreads();
  return lookup;
}

__global__ void search_kernel(const ZkPowV5Job *job,
                              const uint64_t *start_nonce, uint64_t attempts,
                              uint64_t *winner) {
  extern __shared__ uint64_t shared_leaves[];
  const uint8_t *lookup = shared_lookup(shared_leaves);
  uint64_t *leaves = shared_leaves + threadIdx.x * kLeafSlotsPerThread;

  uint64_t attempt = static_cast<uint64_t>(blockIdx.x) * blockDim.x + threadIdx.x;
  const uint64_t stride = static_cast<uint64_t>(gridDim.x) * blockDim.x;
  for (; attempt < attempts; attempt += stride) {
    uint64_t nonce[5];
    uint64_t digest[5];
    nonce_add_device(start_nonce, attempt, nonce);
    v5_digest_state(job, nonce, digest, leaves, lookup);
    if (digest_meets_target_state(digest, job)) {
      atomicMin(reinterpret_cast<unsigned long long *>(winner),
                static_cast<unsigned long long>(attempt));
    }
  }
}

__global__ void digest_kernel(const ZkPowV5Job *job, const uint64_t *nonce,
                              uint64_t *digest_output) {
  extern __shared__ uint64_t shared_leaves[];
  const uint8_t *lookup = shared_lookup(shared_leaves);
  if (threadIdx.x != 0) {
    return;
  }
  uint64_t digest[5];
  v5_digest_state(job, nonce, digest, shared_leaves, lookup);
#pragma unroll
  for (int limb = 0; limb < 5; ++limb) {
    digest_output[limb] = digest[limb];
  }
}

#else

constexpr uint32_t kThreadsPerAttempt = 16;
constexpr uint32_t kLeafSlotsPerThread = 0;
constexpr uint32_t kLookupBytes = 0;

__global__ void search_kernel(const ZkPowV5Job *job,
                              const uint64_t *start_nonce, uint64_t attempts,
                              uint64_t *winner) {
  __shared__ uint8_t lookup[256];
  for (int index = threadIdx.x; index < 256; index += blockDim.x) {
    lookup[index] = kLookupTable[index];
  }
  __syncthreads();

  const int lane = threadIdx.x & 15;
  const uint32_t mask = (threadIdx.x & 16) == 0 ? 0x0000ffffU : 0xffff0000U;
  uint64_t attempt =
      (static_cast<uint64_t>(blockIdx.x) * blockDim.x + threadIdx.x) >> 4;
  const uint64_t stride =
      (static_cast<uint64_t>(gridDim.x) * blockDim.x) >> 4;
  for (; attempt < attempts; attempt += stride) {
    const uint64_t digest =
        v5_digest_limb(job, start_nonce, attempt, lane, mask, lookup);
    const bool meets_target =
        digest_meets_target(digest, job, lane, mask);
    if (lane == 0 && meets_target) {
      atomicMin(reinterpret_cast<unsigned long long *>(winner),
                static_cast<unsigned long long>(attempt));
    }
  }
}

__global__ void digest_kernel(const ZkPowV5Job *job,
                              const uint64_t *nonce,
                              uint64_t *digest_output) {
  __shared__ uint8_t lookup[256];
  for (int index = threadIdx.x; index < 256; index += blockDim.x) {
    lookup[index] = kLookupTable[index];
  }
  __syncthreads();
  if (threadIdx.x >= 16) {
    return;
  }
  const int lane = threadIdx.x;
  const uint64_t digest =
      v5_digest_limb(job, nonce, 0, lane, 0x0000ffffU, lookup);
  if (lane < 5) {
    digest_output[lane] = digest;
  }
}

#endif  // ZK_POW_V5_FAST_MDS

void add_nonce_host(const uint64_t start[5], uint64_t increment,
                    uint64_t output[5]) {
  unsigned __int128 carry = increment;
  for (int limb = 0; limb < 5; ++limb) {
    const unsigned __int128 sum =
        static_cast<unsigned __int128>(start[limb]) + carry;
    output[limb] = static_cast<uint64_t>(sum % kPrime);
    carry = sum / kPrime;
  }
}

int check(cudaError_t error) { return static_cast<int>(error); }

// Bytes of dynamic shared memory one block needs: a leaf buffer per thread
// plus the shared S-box table. Zero for the original kernel, which keeps the
// table in statically declared shared memory.
size_t shared_bytes(uint32_t threads_per_block) {
#if ZK_POW_V5_FAST_MDS
  return static_cast<size_t>(threads_per_block) * kLeafSlotsPerThread *
             sizeof(uint64_t) +
         kLookupBytes;
#else
  (void)threads_per_block;
  return 0;
#endif
}

}  // namespace

struct ZkPowCudaSession {
  uint32_t device;
  uint32_t blocks_per_sm;
  uint32_t threads_per_block;
  uint32_t multiprocessors;
  cudaStream_t stream;
  cudaEvent_t started;
  cudaEvent_t stopped;
  ZkPowV5Job *device_job;
  uint64_t *device_nonce;
  uint64_t *device_winner;
  uint64_t *device_digest;
};

extern "C" int zk_pow_cuda_device_count(uint32_t *count) {
  if (count == nullptr) {
    return check(cudaErrorInvalidValue);
  }
  int value = 0;
  const cudaError_t error = cudaGetDeviceCount(&value);
  if (error == cudaSuccess) {
    *count = static_cast<uint32_t>(value);
  }
  return check(error);
}

extern "C" int zk_pow_cuda_device_name(uint32_t device, char *name,
                                         uint32_t name_len) {
  if (name == nullptr || name_len == 0) {
    return check(cudaErrorInvalidValue);
  }
  cudaDeviceProp properties{};
  const cudaError_t error = cudaGetDeviceProperties(&properties, device);
  if (error == cudaSuccess) {
    std::strncpy(name, properties.name, name_len - 1);
    name[name_len - 1] = '\0';
  }
  return check(error);
}

extern "C" int zk_pow_cuda_session_create(uint32_t device,
                                            uint32_t blocks_per_sm,
                                            uint32_t threads_per_block,
                                            ZkPowCudaSession **output) {
  if (output == nullptr || blocks_per_sm == 0 || threads_per_block < 32 ||
      threads_per_block > 1024 || threads_per_block % 32 != 0) {
    return check(cudaErrorInvalidValue);
  }
  *output = nullptr;
  cudaError_t error = cudaSetDevice(device);
  if (error != cudaSuccess) {
    return check(error);
  }
  cudaDeviceProp properties{};
  error = cudaGetDeviceProperties(&properties, device);
  if (error != cudaSuccess) {
    return check(error);
  }
  // Each thread needs a leaf buffer in shared memory, so lower the block size
  // until the block fits in what this device allows.
  while (shared_bytes(threads_per_block) > properties.sharedMemPerBlockOptin &&
         threads_per_block > 32) {
    threads_per_block -= 32;
  }
  const size_t shared = shared_bytes(threads_per_block);
  if (shared > properties.sharedMemPerBlockOptin) {
    return check(cudaErrorLaunchOutOfResources);
  }
  if (shared > properties.sharedMemPerBlock) {
    error = cudaFuncSetAttribute(search_kernel,
                                 cudaFuncAttributeMaxDynamicSharedMemorySize,
                                 static_cast<int>(shared));
    if (error != cudaSuccess) {
      return check(error);
    }
  }
  int active_blocks = 0;
  error = cudaOccupancyMaxActiveBlocksPerMultiprocessor(
      &active_blocks, search_kernel, threads_per_block, shared);
  if (error != cudaSuccess) {
    return check(error);
  }
  if (active_blocks == 0) {
    return check(cudaErrorLaunchOutOfResources);
  }

  auto *session = new (std::nothrow) ZkPowCudaSession{};
  if (session == nullptr) {
    return check(cudaErrorMemoryAllocation);
  }
  session->device = device;
  session->blocks_per_sm = blocks_per_sm;
  session->threads_per_block = threads_per_block;
  session->multiprocessors = properties.multiProcessorCount;

#define CUDA_CREATE(call)                \
  do {                                   \
    error = (call);                      \
    if (error != cudaSuccess) {          \
      zk_pow_cuda_session_destroy(session); \
      return check(error);               \
    }                                    \
  } while (0)

  CUDA_CREATE(cudaStreamCreateWithFlags(&session->stream, cudaStreamNonBlocking));
  CUDA_CREATE(cudaEventCreate(&session->started));
  CUDA_CREATE(cudaEventCreate(&session->stopped));
  CUDA_CREATE(cudaMalloc(&session->device_job, sizeof(ZkPowV5Job)));
  CUDA_CREATE(cudaMalloc(&session->device_nonce, sizeof(uint64_t) * 5));
  CUDA_CREATE(cudaMalloc(&session->device_winner, sizeof(uint64_t)));
  CUDA_CREATE(cudaMalloc(&session->device_digest, sizeof(uint64_t) * 5));
#undef CUDA_CREATE

  *output = session;
  return check(cudaSuccess);
}

extern "C" void zk_pow_cuda_session_destroy(ZkPowCudaSession *session) {
  if (session == nullptr) {
    return;
  }
  cudaSetDevice(session->device);
  if (session->device_digest != nullptr) cudaFree(session->device_digest);
  if (session->device_winner != nullptr) cudaFree(session->device_winner);
  if (session->device_nonce != nullptr) cudaFree(session->device_nonce);
  if (session->device_job != nullptr) cudaFree(session->device_job);
  if (session->stopped != nullptr) cudaEventDestroy(session->stopped);
  if (session->started != nullptr) cudaEventDestroy(session->started);
  if (session->stream != nullptr) cudaStreamDestroy(session->stream);
  delete session;
}

extern "C" int zk_pow_cuda_search(ZkPowCudaSession *session,
                                    const ZkPowV5Job *job,
                                    const uint64_t start_nonce[5],
                                    uint64_t attempts,
                                    ZkPowCudaResult *result) {
  if (session == nullptr || job == nullptr || start_nonce == nullptr ||
      result == nullptr || attempts == 0 || attempts >= kPrime ||
      job->pow_len == 0 || job->pow_len > 64) {
    return check(cudaErrorInvalidValue);
  }
  cudaError_t error = cudaSetDevice(session->device);
  if (error != cudaSuccess) return check(error);

  error = cudaMemcpyAsync(session->device_job, job, sizeof(*job),
                          cudaMemcpyHostToDevice, session->stream);
  if (error != cudaSuccess) return check(error);
  error = cudaMemcpyAsync(session->device_nonce, start_nonce,
                          sizeof(uint64_t) * 5, cudaMemcpyHostToDevice,
                          session->stream);
  if (error != cudaSuccess) return check(error);
  error = cudaMemsetAsync(session->device_winner, 0xff, sizeof(uint64_t),
                          session->stream);
  if (error != cudaSuccess) return check(error);

  const uint64_t attempts_per_block =
      session->threads_per_block / kThreadsPerAttempt;
  const uint64_t needed_blocks =
      (attempts + attempts_per_block - 1) / attempts_per_block;
  const uint64_t resident_blocks = static_cast<uint64_t>(session->multiprocessors) *
                                   session->blocks_per_sm;
  const size_t shared = shared_bytes(session->threads_per_block);
  const uint32_t blocks = static_cast<uint32_t>(
      std::max<uint64_t>(1, std::min(needed_blocks, resident_blocks)));

  error = cudaEventRecord(session->started, session->stream);
  if (error != cudaSuccess) return check(error);
  search_kernel<<<blocks, session->threads_per_block, shared, session->stream>>>(
      session->device_job, session->device_nonce, attempts,
      session->device_winner);
  error = cudaGetLastError();
  if (error != cudaSuccess) return check(error);
  error = cudaEventRecord(session->stopped, session->stream);
  if (error != cudaSuccess) return check(error);

  uint64_t winner = ULLONG_MAX;
  error = cudaMemcpyAsync(&winner, session->device_winner, sizeof(winner),
                          cudaMemcpyDeviceToHost, session->stream);
  if (error != cudaSuccess) return check(error);
  error = cudaStreamSynchronize(session->stream);
  if (error != cudaSuccess) return check(error);

  float elapsed_ms = 0;
  error = cudaEventElapsedTime(&elapsed_ms, session->started, session->stopped);
  if (error != cudaSuccess) return check(error);

  std::memset(result, 0, sizeof(*result));
  result->attempts = attempts;
  result->kernel_ms = elapsed_ms;
  result->found = winner != ULLONG_MAX;
  if (result->found != 0) {
    add_nonce_host(start_nonce, winner, result->nonce);
  } else {
    add_nonce_host(start_nonce, attempts, result->nonce);
  }
  return check(cudaSuccess);
}

extern "C" int zk_pow_cuda_digest(ZkPowCudaSession *session,
                                    const ZkPowV5Job *job,
                                    const uint64_t nonce[5],
                                    uint64_t digest[5]) {
  if (session == nullptr || job == nullptr || nonce == nullptr ||
      digest == nullptr || job->pow_len == 0 || job->pow_len > 64) {
    return check(cudaErrorInvalidValue);
  }
  cudaError_t error = cudaSetDevice(session->device);
  if (error != cudaSuccess) return check(error);
  error = cudaMemcpyAsync(session->device_job, job, sizeof(*job),
                          cudaMemcpyHostToDevice, session->stream);
  if (error != cudaSuccess) return check(error);
  error = cudaMemcpyAsync(session->device_nonce, nonce, sizeof(uint64_t) * 5,
                          cudaMemcpyHostToDevice, session->stream);
  if (error != cudaSuccess) return check(error);
#if ZK_POW_V5_FAST_MDS
  const uint32_t digest_threads = 32;
#else
  const uint32_t digest_threads = 256;
#endif
  digest_kernel<<<1, digest_threads, shared_bytes(digest_threads),
                  session->stream>>>(
      session->device_job, session->device_nonce, session->device_digest);
  error = cudaGetLastError();
  if (error != cudaSuccess) return check(error);
  error = cudaMemcpyAsync(digest, session->device_digest, sizeof(uint64_t) * 5,
                          cudaMemcpyDeviceToHost, session->stream);
  if (error != cudaSuccess) return check(error);
  return check(cudaStreamSynchronize(session->stream));
}

extern "C" const char *zk_pow_cuda_error_string(int error) {
  return cudaGetErrorString(static_cast<cudaError_t>(error));
}
