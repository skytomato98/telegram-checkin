const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const visible = element => element.getClientRects().length > 0;
const attendancePage = () => {
  const text = document.body.innerText;
  return text.includes('考勤已冻结') ||
    (text.includes('补卡') && text.includes('请假') && text.includes('历史'));
};
if (!attendancePage()) {
  const deadline = Date.now() + 8000;
  let entry;
  while (Date.now() < deadline) {
    const candidates = Array.from(document.querySelectorAll('button, a, [role="button"], div, span'))
      .filter(element => visible(element) && ['考勤', '去打卡'].includes(element.textContent.trim()))
      .filter(element => !Array.from(element.children).some(child =>
        visible(child) && child.textContent.trim() === element.textContent.trim()));
    const preferred = candidates.filter(element => element.textContent.trim() === '去打卡');
    const matches = preferred.length ? preferred : candidates;
    if (matches.length > 1) throw new Error('找到多个考勤入口，请先核对页面，未执行点击');
    if (matches.length === 1) {
      entry = matches[0];
      break;
    }
    await pause(200);
  }
  if (!entry) throw new Error('未找到可见的“考勤”或“去打卡”入口');
  entry.click();
  while (!attendancePage() && Date.now() < deadline) await pause(200);
  if (!attendancePage()) throw new Error('已点击考勤入口，但未识别到考勤页面，请检查页面');
}
const text = document.body.innerText;
return {
  stage: 'attendance_page',
  frozen: text.includes('考勤已冻结'),
  title: document.title,
  url: location.origin + location.pathname,
  text,
  buttons: Array.from(document.querySelectorAll('button, a, [role="button"]'))
    .filter(visible)
    .map(element => ({ text: element.innerText, disabled: element.disabled === true,
      tag: element.tagName, id: element.id, className: element.className }))
};
