// Adapted for GP Studio from WTdusk/WT-Duskboard (AGPL-3.0), 2026-12-20.
#pragma once
#include <algorithm>
#include <array>
#include <cmath>
#include <complex>
#include <cstdint>
#include <numbers>
#include <stdexcept>
#include <vector>

namespace pedal {
// Immutable kernels are prepared off the audio thread. All parameter points
// share the same input history: crossing a grid boundary never resets a tail.
class MorphConvolver {
  public:
    using Complex = std::complex<float>;
    using Impulse = std::array<std::vector<float>, 4>; // LL, RL, LR, RR
    struct FFT {
        int n;
        std::vector<int> reverse;
        std::vector<Complex> roots;
        explicit FFT(int size) : n(size), reverse(n), roots(n/2) {
            for (int i=1;i<n;++i) reverse[i]=(reverse[i/2]>>1)|((i&1)?n/2:0);
            for (int i=0;i<n/2;++i) roots[i]=std::polar(1.f,-2.f*std::numbers::pi_v<float>*float(i)/n);
        }
        void run(Complex *x, bool inverse=false) const noexcept {
            for (int i=0;i<n;++i) if (i<reverse[i]) std::swap(x[i],x[reverse[i]]);
            for (int size=2;size<=n;size*=2) {
                const int half=size/2, step=n/size;
                for (int start=0;start<n;start+=size) for (int j=0;j<half;++j) {
                    const Complex w=inverse?std::conj(roots[j*step]):roots[j*step];
                    const Complex a=x[start+j], b=x[start+j+half]*w;
                    x[start+j]=a+b; x[start+j+half]=a-b;
                }
            }
            if (inverse) for (int i=0;i<n;++i) x[i]/=float(n);
        }
    };
    struct Tier {
        int block=0, offset=0, partitions=0;
        std::vector<std::vector<Complex>> kernels;
        std::vector<unsigned char> collapsed;
    };
    struct Bank {
        static constexpr int headSize=32;
        std::vector<std::array<std::array<float,headSize>,4>> heads;
        std::vector<Tier> tiers;
        int samples=0;
        // Caller can release each source impulse immediately after add().
        explicit Bank(int maximumSamples) : samples(maximumSamples) {
            if (samples < 1 || samples > 48000*180) throw std::runtime_error("IR length out of range");
            const std::array<int,4> blocks{32,256,2048,16384};
            const std::array<int,4> offsets{32,512,4096,32768};
            for (int i=0;i<4;++i) {
                const int end=i==3?samples:std::min(samples,offsets[i+1]);
                if (end>offsets[i]) tiers.push_back({blocks[i],offsets[i],(end-offsets[i]+blocks[i]-1)/blocks[i],{},{}});
            }
        }
        void add(const Impulse &ir) {
            const auto length=ir[0].size();
            if (length>size_t(samples) || std::any_of(ir.begin(),ir.end(),[&](const auto &v){return v.size()!=length;}))
                throw std::runtime_error("Invalid stereo matrix shape");
            std::array<std::array<float,headSize>,4> head{};
            for (int c=0;c<4;++c) for (int j=0;j<std::min(int(length),headSize);++j) {
                if (!std::isfinite(ir[c][j])) throw std::runtime_error("Nonfinite IR");
                head[c][j]=ir[c][j];
            }
            heads.push_back(head);
            const bool collapsed=ir[0]==ir[2] && ir[1]==ir[3];
            const int channels=collapsed?2:4;
            for (auto &t:tiers) {
                const int bins=t.block+1;
                // Do not store zero partitions for shorter members of the bank.
                const int count=std::max(0,(int(length)-t.offset+t.block-1)/t.block);
                const int parts=std::min(t.partitions,count);
                std::vector<Complex> spectrum(size_t(parts)*channels*bins), work(t.block*2);
                FFT fft(t.block*2);
                for (int p=0;p<parts;++p) for (int c=0;c<channels;++c) {
                    std::fill(work.begin(),work.end(),Complex{});
                    for (int j=0;j<t.block;++j) {
                        const int sample=t.offset+p*t.block+j;
                        if (sample<int(length)) {
                            if (!std::isfinite(ir[c][sample])) throw std::runtime_error("Nonfinite IR");
                            work[j]=ir[c][sample];
                        }
                    }
                    fft.run(work.data());
                    std::copy_n(work.data(),bins,spectrum.data()+(p*channels+c)*bins);
                }
                t.kernels.push_back(std::move(spectrum));
                t.collapsed.push_back(collapsed);
            }
        }
    };
    struct Weight { int index=0; float value=0; };
    struct Selection {
        std::array<Weight,8> values{};
        int count=0;
        void add(int index,float value) { if (value>0 && count<8) values[count++]={index,value}; }
    };
    explicit MorphConvolver(const Bank &source) : bank(source), weights(bank.heads.size()), targets(weights.size()) {
        if (weights.empty()) throw std::runtime_error("Empty IR bank");
        for (const auto &t:bank.tiers) {
            stages.emplace_back(t,weights.size());
            stages.back().selected.reserve(weights.size());
        }
    }
    void reset() noexcept {
        position=0;
        for (auto &h:head) h.fill(0.f);
        for (auto &s:stages) {
            s.fill=s.cursor=0;
            s.job=20;
            s.initialized=false;
            for (auto &v:s.captured) std::fill(v.begin(),v.end(),0.f);
            for (auto &v:s.history) std::fill(v.begin(),v.end(),Complex{});
            for (auto &v:s.output) std::fill(v.begin(),v.end(),0.f);
        }
    }
    void setSelection(const Selection &selection, bool immediate=false) noexcept {
        std::fill(targets.begin(),targets.end(),0.f);
        for (int i=0;i<selection.count;++i) {
            const auto &w=selection.values[i];
            if (w.index>=0 && w.index<int(targets.size()) && std::isfinite(w.value)) targets[w.index]+=std::clamp(w.value,0.f,1.f);
        }
        if (immediate || !initialized) { std::copy(targets.begin(),targets.end(),weights.begin()); initialized=true; }
    }
    void process(const float *inL,const float *inR,float *outL,float *outR,int count) noexcept {
        for (int i=0;i<count;++i,++position) {
            const float l=std::isfinite(inL[i])?inL[i]:0.f, r=std::isfinite(inR[i])?inR[i]:0.f;
            head[0][position%Bank::headSize]=l; head[1][position%Bank::headSize]=r;
            float yl=0,yr=0;
            for (size_t k=0;k<weights.size();++k) {
                // 30 ms one-pole parameter smoothing; no nearest-neighbour switch.
                weights[k]+=(targets[k]-weights[k])*(1.f/1440.f);
                if (std::abs(weights[k])<1.e-7f) continue;
                float a=0,b=0;
                for (int j=0;j<Bank::headSize;++j) {
                    const int h=int((position+Bank::headSize-j)%Bank::headSize);
                    a+=head[0][h]*bank.heads[k][0][j]+head[1][h]*bank.heads[k][2][j];
                    b+=head[0][h]*bank.heads[k][1][j]+head[1][h]*bank.heads[k][3][j];
                }
                yl+=a*weights[k]; yr+=b*weights[k];
            }
            for (size_t s=0;s<stages.size();++s) {
                auto &state=stages[s]; const auto &tier=bank.tiers[s];
                if(state.job<20) advance(tier,state,state.budget);
                const int ring=int(position%state.output[0].size());
                yl+=state.output[0][ring]; yr+=state.output[1][ring];
                state.output[0][ring]=state.output[1][ring]=0;
                state.input[0][state.fill]=l; state.input[1][state.fill]=r;
                if (++state.fill==tier.block) {
                    begin(tier,state);
                    if(tier.offset<tier.block*2) renderImmediate(tier,state);
                    state.fill=0;
                }
            }
            outL[i]=yl; outR[i]=yr;
        }
    }
  private:
    struct Stage {
        struct Blend {int index=0;float from=0,to=0;};
        FFT fft;
        int fill=0, cursor=0;
        std::array<std::vector<float>,2> input,output;
        std::array<std::vector<Complex>,2> history,sum,fromSum;
        std::vector<Complex> work;
        std::array<std::vector<float>,2> captured,rendered;
        std::vector<Blend> selected;
        std::vector<float> previousWeights;
        bool initialized=false,morphing=false;
        int job=20,index=0,budget=0,fftIndex=0,fftSize=2,fftStart=0,fftJ=0;
        int selectedIndex=0,part=0,bin=0;
        bool fftReverse=true;
        uint64_t outputStart=0;
        explicit Stage(const Tier &t,size_t kernels):fft(t.block*2),work(t.block*2),previousWeights(kernels) {
            for (int c=0;c<2;++c) {
                input[c].resize(t.block); output[c].resize(t.offset+t.block*2+1);
                history[c].resize(size_t(t.partitions)*(t.block+1)); sum[c].resize(t.block+1);fromSum[c].resize(t.block+1);
                captured[c].resize(t.block*2);rendered[c].resize(t.block);
            }
        }
    };
    // Overlap-save gives complete output blocks for either set of weights.
    // Crossfade the previous/current kernels sample by sample, including their
    // whole shared input history. Merely weighting overlap-add spectra once
    // per block caused full-gain steps on late isolated taps. Long-tier work
    // is still scheduled into the following block before its output deadline.
    void begin(const Tier &t,Stage &s) noexcept {
        for(int c=0;c<2;++c) {
            std::copy_n(s.captured[c].begin()+t.block,t.block,s.captured[c].begin());
            std::copy(s.input[c].begin(),s.input[c].end(),s.captured[c].begin()+t.block);
        }
        s.selected.clear();
        if(!s.initialized) {s.previousWeights=weights;s.initialized=true;}
        s.morphing=false;
        uint64_t products=0;
        const int bins=t.block+1,size=t.block*2;
        for(size_t k=0;k<weights.size();++k) {
            const float from=s.previousWeights[k],to=weights[k];
            if(std::abs(from)>=1.e-7f || std::abs(to)>=1.e-7f) {
                s.selected.push_back({int(k),from,to});
                products+=t.kernels[k].size()/(t.collapsed[k]?2:4);
                if(from!=to) s.morphing=true;
            }
            s.previousWeights[k]=to;
        }
        int logarithm=0;for(int n=size;n>1;n>>=1) ++logarithm;
        // Two input and two/four output transforms, including every scheduled
        // load, reversal, butterfly, save and valid-half output write.
        const uint64_t units=uint64_t(s.morphing?18:12)*size+uint64_t(4)*bins+uint64_t(s.morphing?3:2)*size*logarithm+products;
        s.budget=int((units+t.block-1)/t.block);
        s.job=0;s.index=0;s.selectedIndex=0;s.part=0;s.bin=0;
        s.outputStart=position+1-t.block+t.offset;
    }
    static void startFFT(Stage &s) noexcept {
        s.fftReverse=true;s.fftIndex=0;s.fftSize=2;s.fftStart=0;s.fftJ=0;
    }
    static bool fftSpan(Stage &s,bool inverse,int &remaining) noexcept {
        const int size=s.fft.n;
        if(s.fftReverse) {
            const int count=std::min(size-s.fftIndex,remaining+1);
            const int end=s.fftIndex+count;
            for(int i=s.fftIndex;i<end;++i)
                if(i<s.fft.reverse[i]) std::swap(s.work[i],s.work[s.fft.reverse[i]]);
            s.fftIndex=end;remaining-=count-1;
            if(s.fftIndex==size) s.fftReverse=false;
            return false;
        }
        const int half=s.fftSize/2,step=size/s.fftSize;
        const int count=std::min(half-s.fftJ,remaining+1);
        for(int j=s.fftJ;j<s.fftJ+count;++j) {
            const Complex w=inverse?std::conj(s.fft.roots[j*step]):s.fft.roots[j*step];
            const int i=s.fftStart+j;
            const Complex a=s.work[i],b=s.work[i+half]*w;
            s.work[i]=a+b;s.work[i+half]=a-b;
        }
        remaining-=count-1;s.fftJ+=count;
        if(s.fftJ==half) {
            s.fftJ=0;s.fftStart+=s.fftSize;
            if(s.fftStart==size) {s.fftStart=0;s.fftSize*=2;}
        }
        return s.fftSize>size;
    }
    void advance(const Tier &t,Stage &s,int units) noexcept {
        const int bins=t.block+1,size=t.block*2;
        while(units-- >0 && s.job<20) {
            switch(s.job) {
            case 0: case 3: {
                const int c=s.job==0?0:1;
                s.work[s.index]=s.captured[c][s.index];
                if(++s.index==size) {++s.job;s.index=0;startFFT(s);}
                break;
            }
            case 1: case 4:
                if(fftSpan(s,false,units)) {++s.job;s.index=0;}
                break;
            case 2: case 5: {
                const int c=s.job==2?0:1;
                s.history[c][size_t(s.cursor)*bins+s.index]=s.work[s.index];
                if(++s.index==bins) {++s.job;s.index=0;}
                break;
            }
            case 6:
                s.sum[0][s.index]=s.sum[1][s.index]=Complex{};
                s.fromSum[0][s.index]=s.fromSum[1][s.index]=Complex{};
                if(++s.index==bins) {++s.job;s.index=0;}
                break;
            case 7: {
                // Empty short kernels need no product units.
                while(s.selectedIndex<int(s.selected.size())) {
                    const int k=s.selected[s.selectedIndex].index;
                    const int channels=t.collapsed[k]?2:4;
                    if(size_t(s.part)*channels*bins<t.kernels[k].size()) break;
                    ++s.selectedIndex;s.part=0;
                }
                if(s.selectedIndex==int(s.selected.size())) {++s.job;s.index=0;++units;break;}
                const auto selection=s.selected[s.selectedIndex];
                const int k=selection.index,channels=t.collapsed[k]?2:4;
                const int history=(s.cursor+t.partitions-s.part)%t.partitions;
                // Consume a contiguous span within this sample's existing
                // work budget. Avoid repeating scheduler dispatch, modulo
                // and kernel metadata for every single frequency bin. The
                // accumulation order across kernels/partitions is unchanged.
                const int count=std::min(bins-s.bin,units+1);
                const auto *l=s.history[0].data()+size_t(history)*bins+s.bin;
                const auto *r=s.history[1].data()+size_t(history)*bins+s.bin;
                const auto *h=t.kernels[k].data()+size_t(s.part)*channels*bins+s.bin;
                auto *left=s.sum[0].data()+s.bin,*right=s.sum[1].data()+s.bin;
                auto *oldLeft=s.fromSum[0].data()+s.bin,*oldRight=s.fromSum[1].data()+s.bin;
                if(channels==2) {
                    for(int b=0;b<count;++b) {
                        const Complex a=(l[b]+r[b])*h[b],v=(l[b]+r[b])*h[bins+b];
                        left[b]+=selection.to*a;right[b]+=selection.to*v;
                        if(s.morphing) {oldLeft[b]+=selection.from*a;oldRight[b]+=selection.from*v;}
                    }
                } else {
                    for(int b=0;b<count;++b) {
                        const Complex a=l[b]*h[b]+r[b]*h[bins*2+b],v=l[b]*h[bins+b]+r[b]*h[bins*3+b];
                        left[b]+=selection.to*a;right[b]+=selection.to*v;
                        if(s.morphing) {oldLeft[b]+=selection.from*a;oldRight[b]+=selection.from*v;}
                    }
                }
                units-=count-1;
                s.bin+=count;
                if(s.bin==bins) {s.bin=0;++s.part;}
                break;
            }
            case 8: case 11: case 14: case 17: {
                const int c=(s.job==8 || s.job==14)?0:1;
                const auto &spectrum=s.job<14?s.sum[c]:s.fromSum[c];
                s.work[s.index]=s.index<bins?spectrum[s.index]:std::conj(spectrum[size-s.index]);
                if(++s.index==size) {++s.job;s.index=0;startFFT(s);}
                break;
            }
            case 9: case 12: case 15: case 18:
                if(fftSpan(s,true,units)) {++s.job;s.index=0;}
                break;
            case 10: case 13: {
                const int c=s.job==10?0:1;
                const float value=s.work[t.block+s.index].real()/float(size);
                s.rendered[c][s.index]=value;
                if(!s.morphing) s.output[c][(s.outputStart+s.index)%s.output[c].size()]=value;
                if(++s.index==t.block) {
                    ++s.job;s.index=0;
                    if(s.job==14 && !s.morphing) {s.job=20;s.cursor=(s.cursor+1)%t.partitions;}
                }
                break;
            }
            case 16: case 19: {
                const int c=s.job==16?0:1;
                const float old=s.work[t.block+s.index].real()/float(size);
                const float blend=float(s.index+1)/float(t.block);
                const float value=old+blend*(s.rendered[c][s.index]-old);
                s.output[c][(s.outputStart+s.index)%s.output[c].size()]=value;
                if(++s.index==t.block) {
                    ++s.job;s.index=0;
                    if(s.job==20) s.cursor=(s.cursor+1)%t.partitions;
                }
                break;
            }
            }
        }
    }
    // The 32-sample tier has no scheduling slack. Use contiguous loops here
    // rather than dispatching the bounded-work state machine per butterfly.
    void renderImmediate(const Tier &t,Stage &s) noexcept {
        const int bins=t.block+1,size=t.block*2;
        for(int c=0;c<2;++c) {
            std::copy(s.captured[c].begin(),s.captured[c].end(),s.work.begin());
            s.fft.run(s.work.data());
            std::copy_n(s.work.data(),bins,s.history[c].data()+size_t(s.cursor)*bins);
            std::fill(s.sum[c].begin(),s.sum[c].end(),Complex{});
            std::fill(s.fromSum[c].begin(),s.fromSum[c].end(),Complex{});
        }
        for(const auto &selection:s.selected) {
            const int k=selection.index,channels=t.collapsed[k]?2:4;
            const auto &kernel=t.kernels[k];
            const int parts=int(kernel.size()/(channels*bins));
            for(int p=0;p<parts;++p) {
                const int history=(s.cursor+t.partitions-p)%t.partitions;
                const auto *l=s.history[0].data()+size_t(history)*bins;
                const auto *r=s.history[1].data()+size_t(history)*bins;
                const auto *h=kernel.data()+size_t(p)*channels*bins;
                for(int b=0;b<bins;++b) {
                    const Complex a=channels==2?(l[b]+r[b])*h[b]:l[b]*h[b]+r[b]*h[bins*2+b];
                    const Complex v=channels==2?(l[b]+r[b])*h[bins+b]:l[b]*h[bins+b]+r[b]*h[bins*3+b];
                    s.sum[0][b]+=selection.to*a;s.sum[1][b]+=selection.to*v;
                    if(s.morphing) {s.fromSum[0][b]+=selection.from*a;s.fromSum[1][b]+=selection.from*v;}
                }
            }
        }
        for(int c=0;c<2;++c) {
            for(int b=0;b<size;++b) s.work[b]=b<bins?s.sum[c][b]:std::conj(s.sum[c][size-b]);
            s.fft.run(s.work.data(),true);
            for(int j=0;j<t.block;++j) {
                const float value=s.work[t.block+j].real();
                s.rendered[c][j]=value;
                if(!s.morphing) s.output[c][(s.outputStart+j)%s.output[c].size()]=value;
            }
            if(s.morphing) {
                for(int b=0;b<size;++b) s.work[b]=b<bins?s.fromSum[c][b]:std::conj(s.fromSum[c][size-b]);
                s.fft.run(s.work.data(),true);
                for(int j=0;j<t.block;++j) {
                    const float old=s.work[t.block+j].real(),blend=float(j+1)/float(t.block);
                    s.output[c][(s.outputStart+j)%s.output[c].size()]=old+blend*(s.rendered[c][j]-old);
                }
            }
        }
        s.cursor=(s.cursor+1)%t.partitions;s.job=20;
    }
    const Bank &bank;
    std::vector<Stage> stages;
    std::vector<float> weights,targets;
    std::array<std::array<float,Bank::headSize>,2> head{};
    uint64_t position=0;
    bool initialized=false;
};
} // namespace pedal
