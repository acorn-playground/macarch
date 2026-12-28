//! BBC BASIC programs, to and from text. (That the tokens are BASIC V's
//! own is checked against the interpreter, on the machine.)

use arc_media::basic;

const SAMPLE: [&str; 36] = [
    "10 REM Hello: \"world\"",
    "20 A%=&FF:B=1.5E3:C$=\"PRINT\":DIM D%(3),E(2,2)",
    "30 FOR I%=1 TO 10 STEP 2:PRINT I%;:NEXT",
    "40 IF A%>3 THEN PRINT \"YES\" ELSE PRINT \"NO\"",
    "50 IF A% THEN 100 ELSE 200",
    "60 GOTO 30:GOSUB 1000:RESTORE 20",
    "70 PROCdraw(1,2):X=FNsum(3)",
    "80 CASE A% OF",
    "90 WHEN 1,2:PRINT \"one\"",
    "100 OTHERWISE PRINT \"other\"",
    "110 ENDCASE",
    "120 WHILE A%<10:A%+=1:ENDWHILE",
    "130 IF A%=1 THEN",
    "140 PRINT 1",
    "150 ELSE",
    "160 PRINT 2",
    "170 ENDIF",
    "180 SYS \"OS_Write0\",A%:SWAP A%,B%",
    "190 CIRCLE FILL 100,100,50:RECTANGLE 0,0,10,10:ELLIPSE 1,2,3,4:ORIGIN 0,0",
    "200 MOUSE X%,Y%,B%:WAIT:TINT 1,2:POINT 1,2:Z=POINT(1,2)",
    "210 TIME=0:PAGE=&9000:T=TIME:P=PAGE:LOMEM=LOMEM",
    "220 DATA 1,2,PRINT",
    "230 PRINT LEFT$(A$,2)+MID$(A$,1,2)+RIGHT$(A$,1)+STRING$(3,\"x\")+STR$(4)+CHR$(65)",
    "240 *CAT",
    "250 X=SUM(D%()):Y=SUMLEN(C$())",
    "260 ON ERROR PRINT REPORT$:END",
    "270 LOCAL ERROR:ON ERROR LOCAL PRINT ERR,ERL",
    "280 ENDPROC:QUIT:END",
    "290 TRUEX=1:ENDX=2:PI=3",
    "300 DEF PROCdraw(a,b):LOCAL c:c=a*b DIV 2 MOD 3:ENDPROC",
    "310 DEF FNsum(n)=n+1",
    "320 SOUND 1,-15,100,10:ENVELOPE 1,2,3,4,5,6,7,8,9,10,11,12,13,14:BEATS 4:TEMPO 100:VOICES 4:VOICE 1,\"WaveSynth\":STEREO 1,0",
    "330 INSTALL \"Lib\":LIBRARY \"Lib\":OVERLAY a$()",
    "340 OSCLI \"CAT\":CALL &8000:A=USR(&8000)",
    "350 REPEAT:UNTIL TRUE OR FALSE AND NOT EOF#1",
    "360 VDU 7:CLS:CLG:COLOUR 1:GCOL 0,1:MODE 12:MOVE 0,0:DRAW 1,1:PLOT 85,1,1",
];

#[test]
fn listing_round_trips() {
    let program = basic::tokenise(&SAMPLE.join("\n")).unwrap();
    assert!(basic::is_program(&program));
    let listed = basic::list(&program, false);
    assert_eq!(listed.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>(), SAMPLE);
}
