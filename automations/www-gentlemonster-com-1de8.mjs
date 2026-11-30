// ego-rec compile 6b0d1de8: Home | 젠틀몬스터 공식 온라인 스토어
// Run with `ego-rec test <file>` (stops before payment) or `ego-rec run <file>` (real payment).
// With `--speed N`, each step first waits out its recorded pause (`gap`, ms) divided by N.
// A gesture step plays its recorded wheel, drag, or touch input at the recorded pace.
const REC = "6b0d1de8";
const SCRIPT = "www-gentlemonster-com-1de8";
if (!globalThis.__egoRec) throw new Error("Run through `ego-rec test` or `ego-rec run`.");
const ARGS = globalThis.__egoRec.args;
const STOP_BEFORE_AT_MOST_ONCE = globalThis.__egoRec.stopBeforeAtMostOnce;
const EXT_ID = "hacjfebiagkihcmmobkiniihcclmlhpd";
const PARAMS = {
};
const START_INPUTS = [];
const LOGIN = null;
const TEST_STOP_STEP = null;
// The device DevTools emulated while recording; the run emulates it again.
const VIEWPORT = {"width":393,"height":852,"dpr":3.0,"mobile":true,"touch":1,"user_agent":"Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1"};
const STEPS = [
  {"kind":"goto","n":1,"value":{"literal":"https://www.gentlemonster.com/kr/ko"}},
  {"follows":true,"gap":4090,"kind":"goto","n":2,"value":{"literal":"https://www.gentlemonster.com/kr/ko/category/intelligent-eyewear/shop-all"}},
  {"gap":1644,"gesture":{"fx":0.46,"fy":0.579,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[44.2,[[0,3.4,9.2]]],[51.8,[[0,6.3,23.7]]],[69.2,[[0,7.1,41.7]]],[83.6,[[0,7.1,51.6]]],[89.3,[[0,7.1,63.4]]],[96.9,[[0,2.3,92.3]]],[117.3,[[0,-3.3,118.5]]],[126.7,[[0,-6.6,136.6]]],[134.3,[[0,-8.2,148.4]]],[143.9,[[0,-9.7,158.3]]],[151.4,[[0,-10.5,175.5]]],[157.3,[[0,-11.3,185.4]]],[167.3,[]]]},"x":168.4,"y":339.1},"kind":"gesture","locators":["loc=css:#\\31  > a > div > div:nth-of-type(1) > div:nth-of-type(1) > div > figure > img"],"n":3},
  {"gap":589,"gesture":{"fx":0.47,"fy":0.542,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[9.0,[[0,2.6,15.6]]],[39.2,[[0,4.1,23.7]]],[44.7,[[0,4.9,34.5]]],[51.9,[[0,7.3,80.6]]],[75.7,[[0,7.3,93.3]]],[81.7,[[0,9.0,115.4]]],[90.2,[[0,11.5,151.0]]],[105.3,[[0,12.3,163.6]]],[115.0,[[0,13.1,176.3]]],[122.3,[[0,13.9,189.8]]],[150.4,[[0,13.9,195.2]]],[156.7,[[0,13.9,202.5]]],[164.7,[]]]},"x":175.4,"y":383.3},"kind":"gesture","locators":["loc=css:#\\30  > a > div > div:nth-of-type(1) > div:nth-of-type(1) > div > figure > img"],"n":4},
  {"gap":512,"gesture":{"fx":0.5,"fy":0.53,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[32.9,[[0,3.4,-12.0]]],[49.7,[[0,4.8,-17.4]]],[55.0,[[0,6.2,-23.7]]],[61.1,[[0,11.5,-44.5]]],[76.1,[[0,13.9,-55.4]]],[84.7,[[0,16.2,-67.1]]],[92.7,[[0,17.8,-78.9]]],[99.8,[[0,20.1,-90.6]]],[106.2,[[0,21.7,-103.3]]],[112.8,[[0,23.3,-115.0]]],[121.0,[]]]},"x":196.7,"y":518.1},"kind":"gesture","locators":["loc=css:#\\30  > a > div > div:nth-of-type(1) > div:nth-of-type(1) > div > figure > img"],"n":5},
  {"gap":328,"gesture":{"fx":0.855,"fy":0.351,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[43.8,[[0,1.2,10.1]]],[57.6,[[0,2.0,18.3]]],[65.4,[[0,2.0,25.5]]],[73.8,[[0,2.0,32.7]]],[80.3,[[0,2.0,39.9]]],[87.6,[[0,0.5,54.3]]],[102.4,[[0,-0.1,58.8]]],[110.8,[[0,-0.7,61.5]]],[117.9,[[0,-0.7,62.0]]],[127.5,[[0,-0.7,62.2]]],[185.9,[]]]},"x":229.2,"y":345.4},"kind":"gesture","locators":["loc=css:#\\30  > div > a > p"],"n":6},
  {"expect":{"url":"https://www.gentlemonster.com/kr/ko/item/S11005572/ggs00101"},"gap":529,"kind":"click","locators":["loc=css:#\\30  > a > div > div:nth-of-type(1) > div:nth-of-type(1)"],"n":7},
  {"gap":994,"gesture":{"fx":0.57,"fy":0.579,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[49.8,[[0,0.5,-8.7]]],[60.9,[[0,0.5,-9.6]]],[66.9,[[0,0.5,-18.6]]],[83.1,[[0,0.5,-21.4]]],[91.0,[[0,0.5,-34.0]]],[104.8,[[0,-0.3,-42.1]]],[113.1,[[0,-0.3,-45.7]]],[122.1,[[0,-0.9,-49.3]]],[127.8,[[0,-1.4,-52.0]]],[137.5,[[0,-2.1,-57.4]]],[144.1,[[0,-2.7,-60.1]]],[150.7,[[0,-2.7,-60.4]]],[294.3,[]]]},"x":251.5,"y":356.2},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(1) > div > figure > img"],"n":8},
  {"gap":506,"gesture":{"fx":0.581,"fy":0.54,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[6.3,[[0,-48.8,0.0]]],[34.4,[[0,-80.4,0.0]]],[57.4,[[0,-99.4,0.0]]],[64.8,[[0,-114.8,0.0]]],[73.0,[[0,-131.1,0.0]]],[80.6,[[0,-172.7,0.0]]],[90.1,[[0,-183.6,0.8]]],[95.2,[]]]},"x":260.1,"y":272.8},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(1) > div > figure > img"],"n":9},
  {"gap":493,"gesture":{"fx":0.551,"fy":0.492,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[7.3,[[0,-16.7,0.0]]],[24.2,[[0,-27.6,-0.8]]],[31.4,[[0,-36.6,-1.5]]],[40.0,[[0,-65.5,-2.3]]],[52.7,[[0,-80.9,-3.2]]],[62.5,[[0,-115.3,-3.2]]],[74.7,[[0,-132.5,-3.2]]],[83.0,[[0,-147.8,-3.2]]],[90.3,[]]]},"x":236.6,"y":278.0},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(2) > div > figure > img"],"n":10},
  {"gap":506,"gesture":{"fx":0.569,"fy":0.487,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[47.3,[[0,-8.2,2.7]]],[52.9,[[0,-12.7,2.7]]],[61.8,[[0,-22.6,2.7]]],[82.8,[[0,-66.9,1.1]]],[96.2,[[0,-85.9,-0.6]]],[104.1,[[0,-98.6,-1.3]]],[113.0,[[0,-130.2,-3.8]]],[130.0,[[0,-139.2,-4.5]]],[136.3,[]]]},"x":251.1,"y":274.2},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(3) > div > figure > img"],"n":11},
  {"gap":452,"gesture":{"fx":0.562,"fy":0.529,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[22.4,[[0,-4.3,9.9]]],[30.8,[[0,-5.4,12.6]]],[37.9,[[0,-5.9,15.3]]],[44.6,[[0,-8.1,23.4]]],[52.6,[[0,-8.9,29.7]]],[59.5,[[0,-11.6,42.3]]],[74.7,[[0,-13.1,49.5]]],[82.7,[[0,-14.6,57.7]]],[89.7,[[0,-16.0,64.9]]],[98.0,[[0,-16.8,73.0]]],[106.2,[[0,-17.5,81.1]]],[112.9,[[0,-19.0,90.2]]],[120.5,[[0,-19.8,99.2]]],[129.3,[[0,-19.8,109.1]]],[135.4,[[0,-19.8,112.7]]],[142.8,[[0,-20.5,132.6]]],[159.4,[[0,-20.5,146.1]]],[172.5,[[0,-20.5,154.2]]],[180.5,[[0,-20.5,160.5]]],[187.0,[[0,-20.5,164.1]]],[198.6,[[0,-20.5,165.1]]],[209.5,[[0,-20.5,166.2]]],[264.9,[]]]},"x":245.3,"y":264.3},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(4) > div > figure > img"],"n":12},
  {"gap":600,"gesture":{"fx":0.473,"fy":0.542,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[39.4,[[0,19.3,9.9]]],[52.6,[[0,28.4,14.4]]],[64.9,[[0,41.2,19.2]]],[82.4,[[0,85.7,35.5]]],[90.0,[[0,101.9,39.5]]],[97.7,[[0,118.2,42.8]]],[105.4,[[0,129.0,45.1]]],[115.4,[[0,152.5,47.5]]],[131.2,[]]]},"x":175.2,"y":327.2},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(4) > div > figure > img"],"n":13},
  {"gap":337,"gesture":{"fx":0.442,"fy":0.501,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[0.0,[[0,17.1,5.2]]],[21.5,[[0,27.1,7.5]]],[29.1,[[0,44.3,10.8]]],[37.1,[[0,72.3,15.5]]],[50.2,[[0,91.3,18.8]]],[58.2,[[0,103.9,20.4]]],[66.2,[[0,126.0,23.0]]],[74.2,[[0,139.5,24.6]]],[80.3,[[0,160.4,26.2]]],[86.8,[[0,173.9,27.0]]],[118.4,[]]]},"x":131.3,"y":337.4},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(3) > div > figure > img"],"n":14},
  {"gap":295,"gesture":{"fx":0.518,"fy":0.499,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[20.8,[[0,14.4,4.6]]],[32.0,[[0,54.2,13.3]]],[50.8,[[0,86.8,18.2]]],[65.3,[[0,113.2,21.9]]],[72.6,[[0,131.3,23.6]]],[81.9,[[0,166.4,26.9]]],[88.1,[[0,184.5,28.5]]],[97.5,[[0,215.2,30.6]]],[103.0,[[0,241.6,31.5]]],[111.5,[]]]},"x":172.7,"y":336.2},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(2) > div > figure > img"],"n":15},
  {"gap":410,"gesture":{"fx":0.55,"fy":0.554,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[0.0,[[0,11.7,2.3]]],[7.6,[[0,60.6,12.1]]],[29.6,[[0,93.5,17.4]]],[37.5,[[0,113.4,19.9]]],[54.3,[[0,154.3,24.2]]],[60.7,[[0,216.0,26.7]]],[81.6,[[0,229.5,26.7]]],[89.4,[[0,249.4,25.9]]],[97.5,[[0,261.2,25.1]]],[112.1,[]]]},"x":235.4,"y":336.6},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(2) > div > figure > img"],"n":16},
  {"gap":463,"gesture":{"fx":0.269,"fy":0.687,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[0.0,[[0,130.3,17.4]]],[30.0,[[0,145.7,19.1]]],[38.3,[[0,164.6,21.5]]],[44.4,[[0,184.5,23.2]]],[54.6,[[0,205.3,24.9]]],[61.1,[[0,236.1,26.9]]],[72.9,[[0,266.9,27.9]]],[83.6,[[0,319.7,28.8]]],[91.3,[]]]},"x":105.6,"y":326.0},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(2) > div > figure > video"],"n":17},
  {"gap":383,"gesture":{"fx":0.525,"fy":0.697,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[31.5,[[0,12.2,2.0]]],[37.6,[[0,29.4,4.9]]],[52.3,[[0,49.2,9.5]]],[67.3,[[0,70.0,14.5]]],[77.1,[[0,89.9,18.7]]],[82.2,[[0,104.4,21.1]]],[90.0,[[0,130.8,25.8]]],[96.9,[[0,159.4,29.7]]],[107.0,[[0,190.2,32.8]]],[112.5,[[0,216.6,33.7]]],[124.8,[]]]},"x":206.1,"y":329.9},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(2) > div > figure > video"],"n":18},
  {"expect":{"url":"https://www.gentlemonster.com/kr/ko/item/S11005575/ggs00101-bl"},"gap":994,"kind":"click","locators":["loc=role:button[name='블랙 / 블루']","loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(2) > div > div > div:nth-of-type(1) > div:nth-of-type(1) > div:nth-of-type(2) > button:nth-of-type(3)"],"n":19},
  {"gap":1711,"gesture":{"fx":0.69,"fy":0.406,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[0.1,[[0,-9.1,0.5]]],[22.1,[[0,-14.5,1.2]]],[29.8,[[0,-22.6,1.2]]],[37.4,[[0,-31.6,2.0]]],[64.2,[[0,-43.4,2.7]]],[70.1,[[0,-145.1,7.4]]],[83.8,[[0,-155.9,8.2]]],[90.1,[]]]},"x":345.8,"y":219.9},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(1) > div > figure > img"],"n":20},
  {"gap":890,"gesture":{"fx":0.552,"fy":0.635,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[21.7,[[0,1.9,-10.8]]],[28.4,[[0,3.4,-18.1]]],[37.0,[[0,4.8,-25.3]]],[42.0,[[0,6.4,-37.9]]],[51.9,[[0,8.8,-50.6]]],[62.4,[[0,12.2,-72.7]]],[68.4,[[0,17.1,-106.1]]],[81.8,[[0,22.0,-134.7]]],[89.2,[[0,26.4,-169.8]]],[99.0,[]]]},"x":237.3,"y":442.7},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(1) > div > div > div:nth-of-type(1) > div > div:nth-of-type(2) > div > figure > img"],"n":21},
  {"gap":571,"gesture":{"fx":0.658,"fy":0.145,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[48.9,[[0,0.0,-30.2]]],[60.9,[[0,0.8,-44.7]]],[68.2,[[0,3.2,-76.4]]],[83.0,[[0,4.1,-95.4]]],[94.3,[[0,5.9,-121.8]]],[105.4,[[0,7.8,-171.9]]],[113.3,[]]]},"x":251.0,"y":446.7},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(1) > div:nth-of-type(2) > div > div > div:nth-of-type(2) > div > div > div > div:nth-of-type(2) > div:nth-of-type(2) > div > div > div:nth-of-type(2)"],"n":22},
  {"gap":600,"gesture":{"fx":0.696,"fy":0.953,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[88.5,[[0,-0.3,-13.2]]],[103.9,[[0,-0.3,-13.7]]],[112.5,[[0,-0.6,-14.7]]],[119.2,[[0,-0.6,-14.9]]],[126.8,[[0,-0.9,-15.8]]],[143.3,[[0,-1.1,-16.1]]],[150.3,[[0,-1.4,-17.0]]],[159.9,[[0,-2.0,-18.4]]],[171.1,[[0,-2.0,-18.9]]],[180.3,[[0,-2.7,-21.2]]],[194.6,[[0,-2.7,-21.4]]],[204.2,[[0,-2.9,-21.7]]],[237.9,[[0,-2.9,-21.5]]],[247.3,[[0,-2.9,-21.0]]],[254.9,[[0,-1.1,-13.8]]],[268.7,[[0,1.0,-7.5]]],[276.8,[[0,1.7,-1.2]]],[285.1,[[0,2.4,7.0]]],[293.4,[[0,3.2,19.6]]],[299.9,[[0,3.2,29.5]]],[310.6,[[0,3.2,35.9]]],[322.1,[[0,3.2,60.3]]],[332.7,[[0,3.2,83.7]]],[343.9,[[0,2.5,93.7]]],[352.4,[[0,2.5,103.6]]],[359.8,[[0,1.6,122.6]]],[365.6,[[0,1.6,134.3]]],[376.6,[[0,0.9,145.2]]],[382.3,[[0,0.1,156.0]]],[388.7,[[0,-1.5,177.7]]],[404.3,[]]]},"x":251.4,"y":341.8},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2) > div:nth-of-type(3) > div:nth-of-type(4) > p"],"n":23},
  {"gap":617,"gesture":{"fx":0.695,"fy":0.368,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[64.4,[[0,0.8,11.7]]],[72.2,[[0,0.8,16.2]]],[80.2,[[0,0.2,23.4]]],[95.6,[[0,-1.0,27.0]]],[100.9,[[0,-1.6,30.6]]],[108.8,[[0,-2.7,33.3]]],[118.5,[[0,-3.7,36.0]]],[125.8,[[0,-4.0,36.5]]],[131.0,[[0,-4.4,38.3]]],[138.2,[[0,-4.7,38.8]]],[153.2,[[0,-4.9,38.8]]],[235.6,[[0,-4.9,38.5]]],[244.7,[[0,-5.2,38.3]]],[259.0,[[0,-5.2,37.6]]],[268.4,[[0,-5.2,36.6]]],[282.2,[[0,-5.2,36.2]]],[292.3,[[0,-5.5,35.2]]],[297.0,[]]]},"x":255.0,"y":469.2},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2) > div:nth-of-type(2) > div > div:nth-of-type(3) > div > button > video"],"n":24},
  {"gap":549,"gesture":{"fx":0.722,"fy":0.337,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[15.5,[[0,-20.8,-2.5]]],[30.4,[[0,-33.4,-4.9]]],[38.2,[[0,-44.3,-7.2]]],[48.5,[[0,-65.1,-10.6]]],[60.2,[[0,-129.5,-19.2]]],[75.8,[]]]},"x":263.0,"y":492.7},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2) > div:nth-of-type(2) > div > div:nth-of-type(2) > div > button > video"],"n":25},
  {"gap":484,"gesture":{"fx":0.731,"fy":0.295,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[0.0,[[0,-8.1,3.2]]],[21.4,[[0,-10.8,4.3]]],[29.6,[[0,-23.5,6.4]]],[44.7,[[0,-30.7,7.8]]],[52.4,[[0,-44.2,8.6]]],[60.4,[[0,-62.3,8.6]]],[69.3,[[0,-78.6,8.6]]],[77.2,[[0,-91.3,8.6]]],[83.0,[[0,-111.2,8.6]]],[93.9,[[0,-130.2,8.6]]],[101.0,[[0,-160.0,9.4]]],[112.7,[]]]},"x":265.9,"y":476.7},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2) > div:nth-of-type(2) > div > div:nth-of-type(2) > div > button > video"],"n":26},
  {"gap":555,"gesture":{"fx":0.764,"fy":0.156,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[6.6,[[0,-9.9,1.2]]],[22.6,[[0,-18.9,1.2]]],[29.5,[[0,-45.2,2.8]]],[44.5,[[0,-60.5,2.8]]],[51.6,[[0,-109.0,1.9]]],[66.7,[[0,-152.8,-0.6]]],[74.6,[[0,-203.2,-3.1]]],[81.8,[[0,-244.8,-4.3]]],[89.6,[[0,-306.0,-5.7]]],[96.7,[[0,-349.8,-5.7]]],[106.0,[[0,-391.4,-5.7]]],[113.1,[]]]},"x":275.7,"y":488.1},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2) > div:nth-of-type(2) > div > div:nth-of-type(1) > div > button > video"],"n":27},
  {"gap":963,"gesture":{"fx":0.714,"fy":0.0,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[22.2,[[0,-2.8,-11.8]]],[30.2,[[0,-3.3,-14.5]]],[44.3,[[0,-3.3,-16.4]]],[66.0,[[0,-3.3,-19.1]]],[73.9,[[0,-0.3,-50.4]]],[88.6,[[0,0.4,-57.6]]],[96.1,[[0,1.1,-65.7]]],[104.6,[[0,1.9,-74.7]]],[112.1,[[0,1.9,-83.8]]],[119.1,[[0,1.9,-93.7]]],[128.5,[[0,1.9,-103.7]]],[134.1,[[0,1.9,-114.5]]],[145.2,[[0,1.1,-126.2]]],[164.1,[[0,0.3,-149.7]]],[178.6,[[0,0.3,-159.7]]],[186.1,[[0,0.3,-163.2]]],[199.1,[[0,0.3,-184.1]]],[212.0,[[0,1.7,-200.3]]],[223.9,[[0,2.4,-216.5]]],[238.8,[[0,2.4,-218.3]]],[246.5,[[0,2.4,-224.7]]],[254.1,[[0,2.4,-226.5]]],[263.1,[[0,2.4,-231.0]]],[268.5,[[0,2.4,-231.9]]],[278.4,[[0,2.4,-235.5]]],[284.2,[[0,2.4,-236.0]]],[291.1,[[0,2.4,-240.5]]],[306.3,[[0,2.4,-241.5]]],[315.1,[[0,3.0,-244.2]]],[321.6,[[0,3.0,-244.7]]],[328.7,[[0,3.0,-245.1]]],[336.9,[[0,3.0,-246.1]]],[346.1,[[0,3.0,-246.3]]],[351.3,[[0,3.2,-246.8]]],[361.9,[[0,3.2,-247.2]]],[374.0,[[0,3.2,-248.2]]],[388.5,[[0,3.2,-248.4]]],[397.8,[[0,3.2,-248.7]]],[406.3,[[0,3.2,-249.2]]],[419.3,[[0,3.2,-249.6]]],[566.4,[]]]},"x":260.8,"y":363.2},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2) > div:nth-of-type(2) > div > div:nth-of-type(3) > div > button > video"],"n":28},
  {"gap":979,"gesture":{"fx":0.675,"fy":0.241,"input":{"touch":[[0.0,[[0,0.0,0.0]]],[26.8,[[0,2.6,22.5]]],[34.0,[[0,4.0,36.0]]],[50.0,[[0,4.7,42.3]]],[56.2,[[0,5.5,55.9]]],[66.6,[[0,6.2,66.7]]],[79.3,[[0,7.9,116.3]]],[92.8,[[0,7.9,130.7]]],[101.8,[[0,7.9,161.5]]],[109.2,[[0,7.9,176.9]]],[137.1,[[0,7.9,203.3]]],[145.2,[[0,-1.1,325.8]]],[159.5,[[0,-1.1,335.8]]],[167.4,[[0,-1.8,341.2]]],[175.6,[[0,-1.8,349.3]]],[183.4,[[0,-2.4,353.8]]],[191.6,[[0,-2.4,357.4]]],[200.0,[[0,-3.2,363.7]]],[208.7,[[0,-3.2,365.5]]],[213.8,[[0,-3.6,367.8]]],[227.2,[[0,-3.8,368.3]]],[236.3,[[0,-3.8,368.5]]],[242.1,[[0,-4.1,368.5]]],[520.3,[]]]},"x":265.2,"y":113.6},"kind":"gesture","locators":["loc=css:#main-contents > section > div > div:nth-of-type(2) > section:nth-of-type(2)"],"n":29},
];

const { execFile } = await import("node:child_process");
const { bin: EGO_REC_BIN, env: EGO_REC_ENV, speed: SPEED } = globalThis.__egoRec;
// A longer pause in the recording is the user away, not the pace of the flow.
const MAX_GAP = 30_000;
const ACT_TIMEOUT = 15_000;
const CONFIRM_TIMEOUT = 30_000;
const FORM_TIMEOUT = 600_000;
// A gesture whose target never shows plays at its recorded point instead, unless it may pay.
const AIM_TIMEOUT = 5000;
// How long a following goto waits for the step before it to reach its page.
const FOLLOW_TIMEOUT = 3000;
// A gesture that ran this much longer than recorded says so.
const LAG_NOTE_MS = 100;
const CDP_TIMEOUT = 5000;
const CSS_LOCATOR = "loc=css:";
const fetchedSecrets = new Set();

function egoRec(...argv) {
  return new Promise((resolve, reject) => {
    execFile(EGO_REC_BIN, argv, { env: EGO_REC_ENV }, (error, stdout, stderr) => {
      if (error) reject(new Error(`ego-rec ${argv[0]} ${argv[1]}: ${stderr.trim()}`));
      else resolve(stdout);
    });
  });
}

function clean(text) {
  let out = String(text);
  for (const secret of fetchedSecrets) out = out.replaceAll(secret, "***");
  return out;
}

// A finished run hands its space to the user, who keeps its name; the next run takes the first free one.
async function openSpace() {
  const held = new Set((await listTaskSpaces()).filter((s) => s.ownership === "user" || s.ownership === "agentDelegatedToUser").map((s) => s.name));
  let name = SCRIPT;
  for (let n = 2; held.has(name); n += 1) name = `${SCRIPT} (${n})`;
  return taskSpace(name);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const cdp = (page, method, params) => page.cdp(method, params, { timeout: CDP_TIMEOUT });

const task = await openSpace();
const pages = [task.page("p1")];
const touchPages = new Set();
// Under a device's pixel ratio the page sees CDP wheel deltas scaled by screen / device ratio.
const WHEEL_SCALE = VIEWPORT ? VIEWPORT.dpr / (await pages[0].evaluate(() => devicePixelRatio).catch(() => VIEWPORT.dpr)) : 1;

// Emulation lasts while this process runs: a page kept for the user returns to the browser's size.
async function emulate(page) {
  if (!VIEWPORT) return;
  const { width, height, dpr, mobile, touch, user_agent: userAgent } = VIEWPORT;
  await cdp(page, "Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: dpr, mobile, screenWidth: width, screenHeight: height });
  if (touch > 0) {
    await cdp(page, "Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: touch });
    touchPages.add(page);
  }
  if (userAgent) await cdp(page, "Emulation.setUserAgentOverride", { userAgent });
}

async function ensureInputs(keys) {
  if (!keys.length) return;
  const missing = JSON.parse(await egoRec("input", "missing", REC, ...keys));
  if (!missing.length) return;
  const form = await task.newPage();
  await form.goto(`chrome-extension://${EXT_ID}/input.html?rec=${REC}&keys=${encodeURIComponent(missing.join(","))}`);
  await form.waitForFunction(() => window.__egoRecDone === true, undefined, { timeout: FORM_TIMEOUT });
  await form.close();
}

async function input(key) {
  const value = JSON.parse(await egoRec("input", "get", REC, key))[key];
  if (value === undefined) throw new Error(`no value for ${key}`);
  fetchedSecrets.add(value);
  return value;
}

async function firstLocator(page, locators, timeout = ACT_TIMEOUT) {
  const deadline = Date.now() + timeout;
  for (;;) {
    for (const locator of locators) {
      const found = await page.waitForSelector(locator, { state: "visible", timeout: 300 }).then(() => true, () => false);
      if (found) return locator;
    }
    if (Date.now() >= deadline) return null;
    await page.waitForTimeout(200);
  }
}

async function act(page, locators, action) {
  const deadline = Date.now() + ACT_TIMEOUT;
  const selectors = cssOf(locators);
  for (;;) {
    let failure;
    for (const locator of locators) {
      try {
        return await action(locator);
      } catch (error) {
        failure = error;
      }
    }
    if (Date.now() >= deadline) throw failure;
    if (selectors.length) await page.evaluate(revealInPage, selectors).catch(() => {});
    await page.waitForTimeout(250);
  }
}

/** The page a URL names, whatever its query and hash. */
function pathOf(href) {
  const { origin, pathname } = new URL(href);
  return origin + pathname.replace(/\/$/, "");
}

/** Whether the page reaches `url`'s path by itself; the query and hash may differ. */
async function arrives(page, url) {
  const deadline = Date.now() + FOLLOW_TIMEOUT;
  for (;;) {
    if (pathOf(await page.url()) === pathOf(url)) return true;
    if (Date.now() >= deadline) return false;
    await page.waitForTimeout(200);
  }
}

/**
 * Runs in the page. Scrolls the nearest rendered ancestor of each missing target into view, for
 * lists that render an item's parts only once it shows. Each compound before a combinator names
 * an ancestor.
 */
function revealInPage(targets) {
  const find = ({ css, nth }) => {
    try {
      return document.querySelectorAll(css)[nth ?? 0] ?? null;
    } catch {
      return null;
    }
  };
  for (const target of targets) {
    if (find(target)) return;
    const cuts = [];
    let quote = null;
    let depth = 0;
    for (let i = 0; i < target.css.length; i += 1) {
      const c = target.css[i];
      if (c === "\\") i += 1;
      else if (quote) quote = c === quote ? null : quote;
      else if (c === '"' || c === "'") quote = c;
      else if (c === "[" || c === "(") depth += 1;
      else if (c === "]" || c === ")") depth -= 1;
      else if (c === " " && depth === 0) cuts.push(i);
    }
    for (const cut of cuts.reverse()) {
      const css = target.css.slice(0, cut).replace(/[\s>]+$/, "");
      const ancestor = css && find({ css });
      if (!ancestor) continue;
      const box = ancestor.getBoundingClientRect();
      if (box.bottom <= 0 || box.top >= innerHeight || box.right <= 0 || box.left >= innerWidth) ancestor.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
      break;
    }
  }
}

/** The CSS locators as `{css, nth}`, with `>> nth=` counting matches from 0 as ego-browser does. */
const cssOf = (locators) =>
  (locators ?? [])
    .filter((l) => l.startsWith(CSS_LOCATOR))
    .map((l) => {
      const [, css, nth] = /^(.*?)(?:\s*>>\s*nth=(\d+))?$/s.exec(l.slice(CSS_LOCATOR.length));
      return { css, nth: nth === undefined ? null : Number(nth) };
    });

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

function urlPattern(template) {
  const escaped = template.split("{}").map(escapeRegExp).join("[^/]+");
  return new RegExp(`^${escaped}/?([?#].*)?$`);
}

async function stepValue(step) {
  if ("secret" in step.value) {
    if (!START_INPUTS.includes(step.value.secret)) await ensureInputs([step.value.secret]);
    return input(step.value.secret);
  }
  if ("param" in step.value) return String(PARAMS[step.value.param]);
  return step.value.literal;
}

async function perform(page, step) {
  switch (step.kind) {
    case "goto":
      if (!step.follows || !(await arrives(page, step.value.literal))) await page.goto(step.value.literal, { timeout: ACT_TIMEOUT * 2 });
      break;
    case "click":
      await act(page, step.locators, (locator) => page.click(locator, { timeout: 3000 }));
      break;
    case "fill": {
      const value = await stepValue(step);
      await act(page, step.locators, (locator) => page.fill(locator, value, { clearFirst: true, timeout: 3000 }));
      break;
    }
    case "select": {
      const value = await stepValue(step);
      await act(page, step.locators, (locator) => page.selectOption(locator, value, { timeout: 3000 }));
      break;
    }
    case "press":
      if (step.locators?.length) await act(page, step.locators, (locator) => page.press(locator, step.value.literal));
      else await page.keyboard.press(step.value.literal);
      break;
    case "gesture":
      await gesture(page, step);
      break;
    case "traverse":
      await traverse(page, step);
      break;
  }
}

/** Back or Forward to the entry holding the step's page, or loads that page when history has none. */
async function traverse(page, step) {
  const url = step.value.literal;
  const history = await cdp(page, "Page.getNavigationHistory").catch(() => null);
  const entry = history && historyEntry(history, step.delta, url);
  if (entry) {
    const moved = await Promise.all([
      page.waitForURL(new RegExp(`^${escapeRegExp(entry.url)}$`), { timeout: ACT_TIMEOUT }),
      cdp(page, "Page.navigateToHistoryEntry", { entryId: entry.id }),
    ]).then(
      () => true,
      () => false,
    );
    if (moved) return void (await page.waitForLoadState().catch(() => {}));
  }
  await page.goto(url, { timeout: ACT_TIMEOUT * 2 });
}

/**
 * The entry `delta` away when it holds `url`'s page, else the nearest one that does, looking the
 * way `delta` points first. Replay's history can be shorter than the recording's, or hold a
 * redirect the recording did not.
 */
function historyEntry({ currentIndex, entries }, delta, url) {
  const at = (index) => (index !== currentIndex && entries[index] && pathOf(entries[index].url) === pathOf(url) ? entries[index] : null);
  if (delta && at(currentIndex + delta)) return at(currentIndex + delta);
  const way = delta > 0 ? 1 : -1;
  for (let d = 1; d < entries.length; d += 1) {
    const entry = at(currentIndex + way * d) ?? at(currentIndex - way * d);
    if (entry) return entry;
  }
  return null;
}

/**
 * Runs in the page. The recorded point when the target is still under it or a scroll puts it back
 * there, else the same spot in the target's visible part, else that spot once the target is
 * scrolled into view. Null while the target is not rendered.
 */
function aimInPage({ selectors, x, y, fx, fy }) {
  const target = selectors
    .map(({ css, nth }) => {
      try {
        return document.querySelectorAll(css)[nth ?? 0] ?? null;
      } catch {
        return null;
      }
    })
    .find(Boolean);
  if (!target) return null;
  const hits = (px, py) => {
    const hit = document.elementFromPoint(px, py);
    return Boolean(hit && (hit === target || target.contains(hit)));
  };
  if (hits(x, y)) return { x, y };
  // The page may have scrolled without a recorded input, such as Back restoring its position.
  if (fx != null && fy != null) {
    const box = target.getBoundingClientRect();
    const [left, top] = [scrollX, scrollY];
    scrollBy({ left: box.left + fx * box.width - x, top: box.top + fy * box.height - y, behavior: "instant" });
    if (hits(x, y)) return { x, y };
    scrollTo({ left, top, behavior: "instant" });
  }
  const spot = () => {
    const box = target.getBoundingClientRect();
    const view = visualViewport ?? { offsetLeft: 0, offsetTop: 0, width: innerWidth, height: innerHeight };
    let left = Math.max(box.left, view.offsetLeft);
    let top = Math.max(box.top, view.offsetTop);
    let right = Math.min(box.right, view.offsetLeft + view.width);
    let bottom = Math.min(box.bottom, view.offsetTop + view.height);
    for (let node = target.parentElement; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      const clip = node.getBoundingClientRect();
      if (style.overflowX !== "visible") [left, right] = [Math.max(left, clip.left), Math.min(right, clip.right)];
      if (style.overflowY !== "visible") [top, bottom] = [Math.max(top, clip.top), Math.min(bottom, clip.bottom)];
    }
    if (right - left < 2 || bottom - top < 2) return null;
    const px = Math.min(Math.max(box.left + (fx ?? 0.5) * box.width, left + 1), right - 1);
    const py = Math.min(Math.max(box.top + (fy ?? 0.5) * box.height, top + 1), bottom - 1);
    return hits(px, py) ? { x: px, y: py } : null;
  };
  const seen = spot();
  if (seen) return seen;
  target.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
  return spot();
}

/** Where the gesture starts. `strict` refuses the recorded point when the target cannot be hit there. */
async function aim(page, step, strict) {
  const { x, y, fx, fy } = step.gesture;
  const selectors = cssOf(step.locators);
  if (!selectors.length) return { x, y };
  const deadline = Date.now() + (strict ? ACT_TIMEOUT : AIM_TIMEOUT);
  for (;;) {
    const point = await page.evaluate(aimInPage, { selectors, x, y, fx, fy }).catch(() => null);
    if (point) return point;
    if (Date.now() >= deadline) break;
    await page.evaluate(revealInPage, selectors).catch(() => {});
    await page.waitForTimeout(250);
  }
  if (strict) throw new Error(`no visible target for the gesture of step ${step.n}`);
  console.log(`step ${step.n}: no visible target; the gesture played at its recorded point`);
  return { x, y };
}

/**
 * Plays samples (`[dt, ...]`) at their recorded times, calling `dispatch(from, to)` with the index
 * range that fell due. The page takes one input per frame, about 17 ms, so samples that fall due
 * together go out as fewer events. Returns how much longer than recorded the replay ran.
 */
async function paced(samples, dispatch) {
  const started = performance.now();
  for (let i = 0; i < samples.length; ) {
    const wait = samples[i][0] - (performance.now() - started);
    if (wait > 0) await sleep(wait);
    const now = performance.now() - started;
    let end = i + 1;
    while (end < samples.length && samples[end][0] <= now) end += 1;
    await dispatch(i, end);
    i = end;
  }
  return performance.now() - started - (samples.at(-1)?.[0] ?? 0);
}

/**
 * Indexes where the path turns back on some axis. Folding keeps them, so the page still reaches
 * each extreme and sees each reversal. `coords` gives a sample's positions.
 */
function pivots(samples, coords) {
  const keep = new Set();
  let heading = [];
  for (let k = 1; k + 1 < samples.length; k += 1) {
    const [a, b, c] = [samples[k - 1], samples[k], samples[k + 1]].map(coords);
    if (a.length !== b.length || b.length !== c.length) {
      heading = [];
      continue;
    }
    b.forEach((value, axis) => {
      heading[axis] = Math.sign(value - a[axis]) || heading[axis] || 0;
      if (heading[axis] * Math.sign(c[axis] - value) < 0) keep.add(k);
    });
  }
  return keep;
}

/** Due wheel samples add up while their modifiers and directions agree, so a reversal still goes out. */
function wheelEvents(due) {
  const events = [];
  for (const [, dx, dy, modifiers] of due) {
    const last = events.at(-1);
    if (last && last.modifiers === modifiers && Math.sign(last.dx) === Math.sign(dx) && Math.sign(last.dy) === Math.sign(dy)) {
      last.dx += dx;
      last.dy += dy;
    } else events.push({ dx, dy, modifiers });
  }
  return events;
}

/** The due samples that go out: every pivot, every one `boundary` says must, and the last. */
function kept(from, to, turns, boundary = () => false) {
  const out = [];
  for (let k = from; k < to; k += 1) if (k === to - 1 || turns.has(k) || boundary(k)) out.push(k);
  return out;
}

const mouse = (page, params) => cdp(page, "Input.dispatchMouseEvent", params);
const fingers = (points) => points.map(([id]) => id).join();

/** `arm` runs just before the first input reaches the page. */
async function gesture(page, step, arm) {
  const { x, y } = await aim(page, step, Boolean(arm));
  arm?.();
  const { wheel, drag, touch } = step.gesture.input;
  let overrun = 0;
  if (wheel) {
    await mouse(page, { type: "mouseMoved", x, y });
    overrun = await paced(wheel, async (from, to) => {
      for (const { dx, dy, modifiers } of wheelEvents(wheel.slice(from, to))) {
        await mouse(page, { type: "mouseWheel", x, y, deltaX: dx * WHEEL_SCALE, deltaY: dy * WHEEL_SCALE, modifiers });
      }
    });
  } else if (drag) {
    const at = ([, dx, dy]) => ({ x: x + dx, y: y + dy });
    await mouse(page, { type: "mouseMoved", x, y });
    await mouse(page, { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    const moves = drag.slice(1);
    if (!moves.length) moves.push([0, 0, 0]);
    const turns = pivots(moves, ([, dx, dy]) => [dx, dy]);
    // The last sample is the release.
    overrun = await paced(moves, async (from, to) => {
      for (const k of kept(from, to, turns)) await mouse(page, { type: "mouseMoved", ...at(moves[k]), button: "left", buttons: 1 });
      if (to === moves.length) await mouse(page, { type: "mouseReleased", ...at(moves.at(-1)), button: "left", buttons: 0, clickCount: 1 });
    });
  } else if (touch) {
    if (!touchPages.has(page)) {
      await cdp(page, "Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: Math.max(1, ...touch.map(([, points]) => points.length)) });
      touchPages.add(page);
    }
    let down = 0;
    const lift = step.gesture.cancelled ? "touchCancel" : "touchEnd";
    const send = async (points) => {
      const type = points.length === 0 ? lift : points.length > down ? "touchStart" : "touchMove";
      await cdp(page, "Input.dispatchTouchEvent", { type, touchPoints: points.map(([id, dx, dy]) => ({ id, x: x + dx, y: y + dy })) });
      down = points.length;
    };
    const turns = pivots(touch, ([, points]) => points.flatMap(([, dx, dy]) => [dx, dy]));
    // A finger down or up always goes out.
    const changes = (k) => k + 1 < touch.length && fingers(touch[k + 1][1]) !== fingers(touch[k][1]);
    overrun = await paced(touch, async (from, to) => {
      for (const k of kept(from, to, turns, changes)) await send(touch[k][1]);
    });
    if (down > 0) await send([]);
  }
  if (overrun > LAG_NOTE_MS) console.log(`step ${step.n}: the gesture ran ${Math.round(overrun)} ms longer than recorded`);
}

async function waitForResponse(page, expect) {
  const deadline = Date.now() + CONFIRM_TIMEOUT;
  const sent = new Map();
  for (;;) {
    for (const event of await page.events()) {
      const params = event.params ?? {};
      if (event.method === "Network.requestWillBeSent" && params.request?.method === expect.method) {
        if (urlPattern(expect.url).test(params.request.url)) sent.set(params.requestId, true);
      }
      if (event.method === "Network.responseReceived" && sent.has(params.requestId)) {
        const status = params.response.status;
        if (status >= 400) throw new Error(`${expect.method} ${expect.url} answered ${status}`);
        return;
      }
    }
    if (Date.now() >= deadline) throw new Error(`no response from ${expect.method} ${expect.url}`);
    await page.waitForTimeout(200);
  }
}

async function performAtMostOnce(page, step) {
  const isGesture = step.kind === "gesture";
  const locator = isGesture ? null : await firstLocator(page, step.locators);
  if (!isGesture && !locator) throw new Error(`no locator matched for step ${step.n}`);
  if (step.expect?.response) {
    await page.cdp("Network.enable");
    await page.events();
  }
  // A paying drag or swipe plays once, as recorded; only a click becomes a click.
  if (isGesture) await gesture(page, step, () => (armed = true));
  else {
    armed = true;
    await page.click(locator, { timeout: 5000 });
  }
  if (step.expect?.response) await waitForResponse(page, step.expect.response);
  if (step.expect?.url) await page.waitForURL(urlPattern(step.expect.url), { timeout: CONFIRM_TIMEOUT });
  if (!step.expect && step === STEPS.at(-1)) throw new Error("the payment has no observable confirmation");
}

// Set once a payment click may have happened: from here on, no failure proves it did not.
let armed = false;
let current = STEPS[0];
let stepStarted = Date.now();
try {
  await emulate(pages[0]);
  await ensureInputs(START_INPUTS);
  for (let index = 0; index < STEPS.length; index += 1) {
    const step = STEPS[index];
    current = step;
    if (STOP_BEFORE_AT_MOST_ONCE && step.n === TEST_STOP_STEP) {
      console.log(`STOPPED before step ${step.n}; test mode never runs it.`);
      break;
    }
    const page = pages[step.tab ?? 0];
    if (LOGIN && step.n === LOGIN.from) {
      const present = await firstLocator(page, step.locators, 3000);
      if (!present && (!LOGIN.post_url || urlPattern(LOGIN.post_url).test(await page.url()))) {
        index = STEPS.findIndex((s) => s.n === LOGIN.to);
        console.log(`already logged in; skipped steps ${LOGIN.from}-${LOGIN.to}`);
        continue;
      }
    }
    // Time the replay already spent since the previous step counts toward the recorded pause.
    const wait = SPEED && step.gap ? Math.min(step.gap, MAX_GAP) / SPEED - (Date.now() - stepStarted) : 0;
    if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
    stepStarted = Date.now();
    const opensTab = STEPS[index + 1]?.tab === pages.length;
    const popup = opensTab ? page.waitForEvent("popup", { timeout: ACT_TIMEOUT }) : null;
    if (step.at_most_once) await performAtMostOnce(page, step);
    else await perform(page, step);
    if (popup) {
      pages.push(await popup);
      await emulate(pages.at(-1));
    }
    if (step.expect?.url && !step.at_most_once) await page.waitForURL(urlPattern(step.expect.url), { timeout: ACT_TIMEOUT });
  }
  console.log(`OK ${SCRIPT}`);
  // A real run leaves its pages open so the user can carry on from where it ended; a test leaves nothing.
  const keep = STOP_BEFORE_AT_MOST_ONCE ? [] : pages.map((page) => page.label).filter(Boolean);
  await task.finish({ keep });
  if (keep.length) console.log(`kept ${keep.length} page(s) for you in task space "${task.name}"`);
} catch (error) {
  console.error(`FAILED at step ${current.n}: ${clean(error?.message ?? error)}`);
  const snapshot = await pages.at(-1).snapshot().catch(() => "");
  if (snapshot) console.error(clean(snapshot));
  if (armed) {
    console.error("UNKNOWN: verify before rerunning");
    process.exit(3);
  }
  process.exit(1);
}
