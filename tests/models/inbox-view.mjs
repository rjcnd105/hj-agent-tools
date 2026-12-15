export function state(v) {
  switch (v.phase) {
    case 'open': return '답변 대기';
    case 'waiting': return v.grant ? '전송권 만료' : '전달 대기';
    case 'claimed': return '전달 중';
    case 'sent': return '수신 확인 대기';
    case 'delivered': return '전달됨';
  }
}

export function step(action, from, to) {
  if (from.revision !== to.revision) return from.revision ? '답변 변경' : '답변 저장';
  if (to.receipt !== from.receipt) return '전송 기록';
  return { Claim: '전송권 획득', Expire: '전송권 만료', Confirm: '수신 확인' }[action] ?? '유지';
}
